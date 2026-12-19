use std::rc::Rc;

use leptos::prelude::*;
use worker_protocol::{RequestKind, ResponseData, SyncConnectionState};

use crate::state::AppState;
use crate::tab_leader::TabRole;

#[component]
pub fn TopBanners(state: AppState) -> impl IntoView {
    let tab_role_sig = state.tab_role;
    let session_sig = state.session;
    let sync_status_sig = state.sync_status;
    let global_error_sig = state.global_error;
    let session_expired_sig = state.session_expired_error;

    let on_takeover = {
        let state = state.clone();
        move |_| {
            if matches!(tab_role_sig.get_untracked(), TabRole::TakingOver) {
                return;
            }
            let Some(controller) = state.tab_leader.get_untracked() else {
                return;
            };
            tab_role_sig.set(TabRole::TakingOver);

            let state_acquired = state.clone();
            let on_acquired: Rc<dyn Fn()> = Rc::new(move || {
                let s = state_acquired.clone();
                s.tab_role.set(TabRole::Leader);
                s.initializing.set(true);

                leptos::task::spawn_local(async move {
                    match s.worker.request(RequestKind::AuthRestoreSession {}).await {
                        Ok(ResponseData::Session(Some(summary))) => {
                            s.session.set(Some(summary));
                            if let Ok(ResponseData::Rooms(rooms)) =
                                s.worker.request(RequestKind::RoomList {}).await
                            {
                                s.rooms.set(rooms);
                            }
                            let _ = s.worker.request(RequestKind::SyncStart {}).await;
                        }
                        Ok(_) => {
                            s.clear_session_data();
                        }
                        Err(err) => {
                            s.global_error.set(Some(err.message));
                        }
                    }
                    s.initializing.set(false);
                });
            });

            controller.request_takeover(on_acquired);
        }
    };

    view! {
        <div class="top-banners">
            {move || {
                let role = tab_role_sig.get();
                match role {
                    TabRole::Follower => view! {
                        <div class="banner banner-warning">
                            <span>
                                "Aplikasi sudah terbuka di tab lain. Sinkronisasi dan E2EE dinonaktifkan di tab ini untuk mencegah korupsi kunci."
                            </span>
                            <button
                                class="btn-primary btn-sm"
                                on:click=on_takeover.clone()
                            >
                                "Gunakan Tab Ini"
                            </button>
                        </div>
                    }.into_any(),
                    TabRole::TakingOver => view! {
                        <div class="banner banner-info">
                            <span>"Mengambil alih sesi sinkronisasi dari tab lain..."</span>
                            <button class="btn-secondary btn-sm" disabled=true>
                                "Mengambil alih..."
                            </button>
                        </div>
                    }.into_any(),
                    TabRole::TakenOver => view! {
                        <div class="banner banner-warning">
                            <span>
                                "Sesi dipindahkan ke tab lain. Tab ini tidak lagi menerima pembaruan."
                            </span>
                            <button
                                class="btn-primary btn-sm"
                                on:click=on_takeover.clone()
                            >
                                "Gunakan Tab Ini"
                            </button>
                        </div>
                    }.into_any(),
                    TabRole::Checking | TabRole::Leader => ().into_any(),
                }
            }}

            {move || {
                if tab_role_sig.get() != TabRole::Leader || session_sig.get().is_none() {
                    return ().into_any();
                }
                let sync = sync_status_sig.get();
                match sync.state {
                    SyncConnectionState::Reconnecting => {
                        let detail = sync
                            .message
                            .unwrap_or_else(|| "Koneksi ke homeserver terputus.".to_string());
                        let retry_text = sync
                            .retry_in_ms
                            .map(|ms| format!(" Mencoba ulang dalam {} detik...", (ms + 999) / 1000))
                            .unwrap_or_default();
                        view! {
                            <div class="banner banner-warning">
                                <span>{format!("{detail}{retry_text}")}</span>
                            </div>
                        }.into_any()
                    }
                    SyncConnectionState::Stopped => {
                        let detail = sync
                            .message
                            .unwrap_or_else(|| "Sinkronisasi terhenti.".to_string());
                        view! {
                            <div class="banner banner-danger">
                                <span>{detail}</span>
                            </div>
                        }.into_any()
                    }
                    _ => ().into_any(),
                }
            }}

            {move || {
                global_error_sig.get().map(|msg| {
                    view! {
                        <div class="banner banner-danger">
                            <span>{msg}</span>
                            <button
                                class="btn-secondary btn-sm"
                                on:click=move |_| global_error_sig.set(None)
                            >
                                "Tutup"
                            </button>
                        </div>
                    }
                })
            }}
        </div>

        {move || {
            let state = state.clone();
            session_expired_sig.get().map(|err| {
                let s = state.clone();
                view! {
                    <div class="modal-backdrop">
                        <div class="modal-card">
                            <h3 class="modal-title">"Sesi Berakhir"</h3>
                            <p>{err.message}</p>
                            <div class="modal-actions">
                                <button
                                    class="btn-primary"
                                    on:click=move |_| {
                                        let st = s.clone();
                                        leptos::task::spawn_local(async move {
                                            let _ = st.worker.request(RequestKind::AuthLogout {}).await;
                                            st.clear_session_data();
                                        });
                                    }
                                >
                                    "Login Kembali"
                                </button>
                            </div>
                        </div>
                    </div>
                }
            })
        }}
    }
}
