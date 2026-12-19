use std::rc::Rc;

use leptos::prelude::*;
use worker_protocol::{PushEventKind, RequestKind, ResponseData};

use crate::components::banners::TopBanners;
use crate::components::chat_view::ChatView;
use crate::components::import_modal::ImportModal;
use crate::components::login::LoginPage;
use crate::components::sidebar::Sidebar;
use crate::config::AppConfig;
use crate::state::{AppState, ImportProgressUi, PresenceInfo};
use crate::tab_leader::{TabLeaderController, TabRole};
use crate::worker_client::WorkerClient;

#[component]
pub fn App() -> impl IntoView {
    let config = AppConfig::load();

    // Deferred signal handle for push event routing
    let state_holder: RwSignal<Option<AppState>> = RwSignal::new(None);
    let push_handler: Rc<dyn Fn(PushEventKind)> = Rc::new(move |evt: PushEventKind| {
        let Some(state) = state_holder.get_untracked() else {
            return;
        };
        handle_push_event(&state, evt);
    });

    let worker = match WorkerClient::spawn(push_handler) {
        Ok(w) => w,
        Err(msg) => {
            return view! {
                <div class="login-page">
                    <div class="login-card">
                        <h1 class="login-title">"Gagal Memulai Aplikasi"</h1>
                        <div class="error-box">{msg}</div>
                    </div>
                </div>
            }.into_any();
        }
    };

    let state = AppState::new(config, worker);
    state_holder.set(Some(state.clone()));

    let on_acquired: Rc<dyn Fn()> = {
        let s = state.clone();
        Rc::new(move || {
            s.tab_role.set(TabRole::Leader);
            let st = s.clone();
            leptos::task::spawn_local(async move {
                match st.worker.request(RequestKind::AuthRestoreSession {}).await {
                    Ok(ResponseData::Session(Some(summary))) => {
                        st.session.set(Some(summary));
                        if let Ok(ResponseData::Rooms(rooms)) =
                            st.worker.request(RequestKind::RoomList {}).await
                        {
                            st.rooms.set(rooms);
                        }
                        let _ = st.worker.request(RequestKind::SyncStart {}).await;
                    }
                    Ok(_) => {
                        st.session.set(None);
                    }
                    Err(err) => {
                        st.global_error.set(Some(err.message));
                    }
                }
                st.initializing.set(false);
            });
        })
    };

    let on_follower: Rc<dyn Fn()> = {
        let s = state.clone();
        Rc::new(move || {
            s.tab_role.set(TabRole::Follower);
            s.initializing.set(false);
        })
    };

    let on_takeover_requested: Rc<dyn Fn()> = {
        let s = state.clone();
        Rc::new(move || {
            if s.tab_role.get_untracked() != TabRole::Leader {
                return;
            }
            let st = s.clone();
            leptos::task::spawn_local(async move {
                let _ = st.worker.request(RequestKind::SyncStop {}).await;
                st.tab_role.set(TabRole::TakenOver);
                if let Some(ctrl) = st.tab_leader.get_untracked() {
                    ctrl.release_lock();
                }
            });
        })
    };

    let controller = TabLeaderController::init(on_acquired, on_follower, on_takeover_requested);
    state.tab_leader.set(Some(controller));

    let state_view = state.clone();
    view! {
        <div class="app-root">
            <TopBanners state=state_view.clone() />

            {move || {
                let role = state_view.tab_role.get();
                if state_view.initializing.get() {
                    return view! {
                        <div class="chat-empty">
                            <p>"Memuat modul enkripsi dan memeriksa sesi..."</p>
                        </div>
                    }.into_any();
                }

                if role == TabRole::Follower && state_view.session.get().is_none() {
                    return view! {
                        <div class="chat-empty">
                            <h2 style="margin: 0 0 8px 0; color: var(--text-primary);">
                                "Sesi Aktif di Tab Lain"
                            </h2>
                            <p style="margin: 0; max-width: 440px;">
                                "Untuk melindungi database kunci E2EE di browser, hanya satu tab yang dapat menjalankan sinkronisasi Matrix pada satu waktu. Klik 'Gunakan Tab Ini' pada banner di atas jika ingin memindahkan sesi ke tab ini."
                            </p>
                        </div>
                    }.into_any();
                }

                if state_view.session.get().is_some() {
                    view! {
                        <>
                            <div class="chat-layout">
                                <Sidebar state=state_view.clone() />
                                <ChatView state=state_view.clone() />
                            </div>
                            <ImportModal state=state_view.clone() />
                        </>
                    }.into_any()
                } else {
                    view! {
                        <LoginPage state=state_view.clone() />
                    }.into_any()
                }
            }}
        </div>
    }.into_any()
}

fn handle_push_event(state: &AppState, evt: PushEventKind) {
    match evt {
        PushEventKind::SyncStatus(status) => {
            state.sync_status.set(status);
        }
        PushEventKind::RoomsUpdated(rooms) => {
            state.rooms.set(rooms);
        }
        PushEventKind::TimelineAppend { room_id, messages } => {
            state.append_timeline_messages(&room_id, messages);
        }
        PushEventKind::TypingUpdate { room_id, user_ids } => {
            state.typing_by_room.update(|map| {
                map.insert(room_id, user_ids);
            });
        }
        PushEventKind::PresenceUpdate {
            user_id,
            presence,
            currently_active,
            last_active_ago_ms,
            status_msg,
        } => {
            state.presence_by_user.update(|map| {
                map.insert(
                    user_id,
                    PresenceInfo {
                        presence,
                        currently_active,
                        last_active_ago_ms,
                        status_msg,
                    },
                );
            });
        }
        PushEventKind::ImportProgress {
            job_id,
            room_id,
            phase,
            sent,
            total,
            failed,
            message,
        } => {
            state.import_progress.set(Some(ImportProgressUi {
                job_id,
                room_id,
                phase,
                sent,
                total,
                failed,
                message,
            }));
        }
        PushEventKind::SessionExpired { error } => {
            state.session_expired_error.set(Some(error));
        }
        PushEventKind::UploadProgress { .. }
        | PushEventKind::DecryptProgress { .. } => {}
        PushEventKind::DeviceTrustChanged {
            user_id,
            device_id,
            trust,
            affected_room_ids,
        } => {
            state.handle_device_trust_changed(&user_id, &device_id, trust, affected_room_ids);
        }
    }
}
