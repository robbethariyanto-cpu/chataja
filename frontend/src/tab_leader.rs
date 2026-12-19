use std::rc::Rc;

use send_wrapper::SendWrapper;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use web_sys::{BroadcastChannel, MessageEvent};

const LOCK_NAME: &str = "matrix_archive_sync_leader";
const CHANNEL_NAME: &str = "matrix_archive_tab_lock";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabRole {
    /// Initial lock check in progress
    Checking,
    /// Active leader tab permitted to run Matrix /sync
    Leader,
    /// Another tab holds the Web Lock
    Follower,
    /// User initiated takeover and waiting for previous leader to release lock
    TakingOver,
    /// Leadership was handed over to another tab
    TakenOver,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
enum TabSignal {
    TakeoverRequest { requester_id: String },
}

#[wasm_bindgen(inline_js = r#"
let activeRelease = null;

export function tryAcquireLeaderLock(lockName, onAcquired, onUnavailable) {
    if (!navigator.locks || typeof navigator.locks.request !== "function") {
        onAcquired();
        return;
    }
    navigator.locks.request(lockName, { ifAvailable: true }, (lock) => {
        if (!lock) {
            onUnavailable();
            return Promise.resolve();
        }
        return new Promise((resolve) => {
            activeRelease = () => {
                activeRelease = null;
                resolve();
            };
            onAcquired();
        });
    }).catch(() => {
        onUnavailable();
    });
}

export function requestLeaderLockQueued(lockName, onAcquired) {
    if (!navigator.locks || typeof navigator.locks.request !== "function") {
        onAcquired();
        return;
    }
    navigator.locks.request(lockName, (lock) => {
        return new Promise((resolve) => {
            activeRelease = () => {
                activeRelease = null;
                resolve();
            };
            onAcquired();
        });
    }).catch((err) => {
        console.error("Web Lock takeover error:", err);
    });
}

export function releaseLeaderLock() {
    if (typeof activeRelease === "function") {
        const fn = activeRelease;
        activeRelease = null;
        fn();
        return true;
    }
    return false;
}
"#)]
extern "C" {
    fn tryAcquireLeaderLock(
        lock_name: &str,
        on_acquired: &js_sys::Function,
        on_unavailable: &js_sys::Function,
    );
    fn requestLeaderLockQueued(lock_name: &str, on_acquired: &js_sys::Function);
    fn releaseLeaderLock() -> bool;
}

#[derive(Clone)]
pub struct TabLeaderController {
    tab_id: String,
    channel: SendWrapper<Option<BroadcastChannel>>,
}

impl TabLeaderController {
    pub fn init(
        on_acquired: Rc<dyn Fn()>,
        on_follower: Rc<dyn Fn()>,
        on_takeover_requested: Rc<dyn Fn()>,
    ) -> Self {
        let tab_id = Uuid::new_v4().to_string();
        let my_tab_id = tab_id.clone();

        let channel = BroadcastChannel::new(CHANNEL_NAME).ok();
        if let Some(ref bc) = channel {
            let on_msg = Closure::<dyn FnMut(MessageEvent)>::new(move |evt: MessageEvent| {
                let Some(raw) = evt.data().as_string() else {
                    return;
                };
                if let Ok(TabSignal::TakeoverRequest { requester_id }) =
                    serde_json::from_str::<TabSignal>(&raw)
                {
                    if requester_id != my_tab_id {
                        on_takeover_requested();
                    }
                }
            });
            bc.set_onmessage(Some(on_msg.as_ref().unchecked_ref()));
            on_msg.forget();
        }

        let acquired_cb = Closure::once(move || {
            on_acquired();
        });
        let unavailable_cb = Closure::once(move || {
            on_follower();
        });

        tryAcquireLeaderLock(
            LOCK_NAME,
            acquired_cb.as_ref().unchecked_ref(),
            unavailable_cb.as_ref().unchecked_ref(),
        );
        acquired_cb.forget();
        unavailable_cb.forget();

        Self {
            tab_id,
            channel: SendWrapper::new(channel),
        }
    }

    pub fn request_takeover(&self, on_acquired: Rc<dyn Fn()>) {
        if let Some(ref bc) = *self.channel {
            let payload = TabSignal::TakeoverRequest {
                requester_id: self.tab_id.clone(),
            };
            if let Ok(json) = serde_json::to_string(&payload) {
                let _ = bc.post_message(&JsValue::from_str(&json));
            }
        }

        let acquired_cb = Closure::once(move || {
            on_acquired();
        });
        requestLeaderLockQueued(LOCK_NAME, acquired_cb.as_ref().unchecked_ref());
        acquired_cb.forget();
    }

    pub fn release_lock(&self) -> bool {
        releaseLeaderLock()
    }
}
