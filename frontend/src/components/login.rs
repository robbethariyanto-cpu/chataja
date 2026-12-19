use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use worker_protocol::{ErrorCode, RequestKind, ResponseData};

use crate::state::AppState;
use crate::tab_leader::TabRole;

#[component]
pub fn LoginPage(state: AppState) -> impl IntoView {
    let homeserver = RwSignal::new(state.config.homeserver_url.clone());
    let username = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let device_name = RwSignal::new("Matrix Archive Web".to_string());

    let loading = RwSignal::new(false);
    let error_msg = RwSignal::new(Option::<String>::None);
    let rate_limit_secs = RwSignal::new(0u32);
    let cooldown_gen = RwSignal::new(0u64);

    let is_read_only = state.config.is_read_only;
    let hint_text = state.config.hint_text.clone();

    let on_submit = {
        let state = state.clone();
        move |ev: web_sys::SubmitEvent| {
            ev.prevent_default();
            if loading.get_untracked() || rate_limit_secs.get_untracked() > 0 {
                return;
            }
            if state.tab_role.get_untracked() != TabRole::Leader {
                error_msg.set(Some(
                    "Tab ini berstatus follower. Klik 'Gunakan Tab Ini' terlebih dahulu sebelum login."
                        .to_string(),
                ));
                return;
            }

            let hs = homeserver.get_untracked();
            let user = username.get_untracked();
            let pass = password.get_untracked();
            let dev = device_name.get_untracked();

            loading.set(true);
            error_msg.set(None);

            let state_async = state.clone();
            leptos::task::spawn_local(async move {
                let res = state_async
                    .worker
                    .request(RequestKind::AuthLogin {
                        homeserver_url: hs,
                        username: user,
                        password: pass,
                        device_display_name: if dev.trim().is_empty() {
                            "Matrix Archive Web".to_string()
                        } else {
                            dev
                        },
                    })
                    .await;

                match res {
                    Ok(ResponseData::Session(Some(summary))) => {
                        password.set(String::new());
                        state_async.session.set(Some(summary));
                        if let Ok(ResponseData::Rooms(rooms)) =
                            state_async.worker.request(RequestKind::RoomList {}).await
                        {
                            state_async.rooms.set(rooms);
                        }
                        let _ = state_async.worker.request(RequestKind::SyncStart {}).await;
                    }
                    Ok(_) => {
                        error_msg.set(Some(
                            "Respons login tidak terduga dari Web Worker.".to_string(),
                        ));
                    }
                    Err(err) => {
                        error_msg.set(Some(err.message.clone()));
                        if err.code == ErrorCode::RateLimited {
                            let secs = err
                                .retry_after_ms
                                .map(|ms| ((ms + 999) / 1000).max(1) as u32)
                                .unwrap_or(5);
                            let gen = cooldown_gen.get_untracked().wrapping_add(1);
                            cooldown_gen.set(gen);
                            rate_limit_secs.set(secs);

                            leptos::task::spawn_local(async move {
                                while cooldown_gen.get_untracked() == gen
                                    && rate_limit_secs.get_untracked() > 0
                                {
                                    TimeoutFuture::new(1000).await;
                                    if cooldown_gen.get_untracked() != gen {
                                        break;
                                    }
                                    rate_limit_secs.update(|s| {
                                        if *s > 0 {
                                            *s -= 1;
                                        }
                                    });
                                }
                            });
                        }
                    }
                }
                loading.set(false);
            });
        }
    };

    view! {
        <div class="login-page">
            <div class="login-card">
                <h1 class="login-title">"Masuk ke chataja"</h1>
                <p class="login-subtitle">
                    "Percakapan seru dan privat, arsip aman, sepenuhnya milik Anda. Semua pesan terenkripsi end-to-end."
                </p>

                {move || {
                    error_msg.get().map(|msg| {
                        view! { <div class="error-box">{msg}</div> }
                    })
                }}

                <form on:submit=on_submit>
                    <div class="form-group">
                        <label class="form-label" for="hs-input">"Homeserver URL"</label>
                        <input
                            id="hs-input"
                            type="url"
                            prop:value=move || homeserver.get()
                            readonly=is_read_only
                            on:input=move |ev| {
                                if !is_read_only {
                                    homeserver.set(event_target_value(&ev));
                                }
                            }
                            required=true
                        />
                        <div class="form-hint">{hint_text}</div>
                    </div>

                    <div class="form-group">
                        <label class="form-label" for="user-input">"Username atau Matrix ID"</label>
                        <input
                            id="user-input"
                            type="text"
                            placeholder="misal: budi atau @budi:domain.com"
                            prop:value=move || username.get()
                            on:input=move |ev| username.set(event_target_value(&ev))
                            required=true
                        />
                    </div>

                    <div class="form-group">
                        <label class="form-label" for="pass-input">"Kata Sandi"</label>
                        <input
                            id="pass-input"
                            type="password"
                            prop:value=move || password.get()
                            on:input=move |ev| password.set(event_target_value(&ev))
                            required=true
                        />
                    </div>

                    <div class="form-group">
                        <label class="form-label" for="dev-input">"Nama Perangkat"</label>
                        <input
                            id="dev-input"
                            type="text"
                            prop:value=move || device_name.get()
                            on:input=move |ev| device_name.set(event_target_value(&ev))
                        />
                    </div>

                    <button
                        type="submit"
                        class="btn-primary login-submit"
                        disabled=move || {
                            loading.get()
                                || rate_limit_secs.get() > 0
                                || state.tab_role.get() != TabRole::Leader
                        }
                    >
                        {move || {
                            let rem = rate_limit_secs.get();
                            if loading.get() {
                                "Sedang masuk...".to_string()
                            } else if rem > 0 {
                                format!("Tunggu {rem} detik...")
                            } else {
                                "Masuk".to_string()
                            }
                        }}
                    </button>
                </form>
            </div>
        </div>
    }
}
