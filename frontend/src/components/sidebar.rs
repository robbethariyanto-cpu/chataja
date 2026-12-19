use leptos::prelude::*;
use worker_protocol::{RequestKind, ResponseData, RoomMembershipKind, SyncConnectionState};

use crate::components::trust_badge_info;
use crate::state::{import_source_label, AppState};
use crate::tab_leader::TabRole;

#[component]
pub fn Sidebar(state: AppState) -> impl IntoView {
    let session_sig = state.session;
    let sync_status_sig = state.sync_status;
    let tab_role_sig = state.tab_role;
    let rooms_sig = state.rooms;
    let selected_room_sig = state.selected_room_id;
    let import_modal_sig = state.import_modal_open;

    let show_create_modal = RwSignal::new(false);
    let room_name = RwSignal::new(String::new());
    let room_topic = RwSignal::new(String::new());
    let invite_raw = RwSignal::new(String::new());
    let create_loading = RwSignal::new(false);
    let create_error = RwSignal::new(Option::<String>::None);
    let joining_room_id = RwSignal::new(Option::<String>::None);

    let on_logout = {
        let state = state.clone();
        move |_| {
            let s = state.clone();
            leptos::task::spawn_local(async move {
                let _ = s.worker.request(RequestKind::AuthLogout {}).await;
                s.clear_session_data();
            });
        }
    };

    let on_select_room = {
        let state = state.clone();
        move |room_id: String| {
            selected_room_sig.set(Some(room_id.clone()));
            let s = state.clone();
            leptos::task::spawn_local(async move {
                match s
                    .worker
                    .request(RequestKind::RoomSelect {
                        room_id: room_id.clone(),
                        limit: 50,
                    })
                    .await
                {
                    Ok(ResponseData::RoomTimeline(page)) => {
                        s.replace_room_timeline(&page.room_id, page.messages, page.prev_batch);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        s.global_error.set(Some(err.message));
                    }
                }
            });
        }
    };

    let on_join_room = {
        let state = state.clone();
        move |room_id: String| {
            if joining_room_id.get_untracked().is_some() {
                return;
            }
            joining_room_id.set(Some(room_id.clone()));
            let s = state.clone();
            leptos::task::spawn_local(async move {
                match s
                    .worker
                    .request(RequestKind::RoomJoin {
                        room_id: room_id.clone(),
                    })
                    .await
                {
                    Ok(ResponseData::Rooms(rooms)) => {
                        s.rooms.set(rooms);
                        s.selected_room_id.set(Some(room_id.clone()));
                        if let Ok(ResponseData::RoomTimeline(page)) = s
                            .worker
                            .request(RequestKind::RoomSelect { room_id, limit: 50 })
                            .await
                        {
                            s.replace_room_timeline(&page.room_id, page.messages, page.prev_batch);
                        }
                    }
                    Ok(_) => {}
                    Err(err) => s.global_error.set(Some(err.message)),
                }
                joining_room_id.set(None);
            });
        }
    };

    let on_create_submit = {
        let state = state.clone();
        move |ev: web_sys::SubmitEvent| {
            ev.prevent_default();
            if create_loading.get_untracked() {
                return;
            }
            create_loading.set(true);
            create_error.set(None);

            let name = room_name.get_untracked();
            let topic_str = room_topic.get_untracked();
            let topic = if topic_str.trim().is_empty() {
                None
            } else {
                Some(topic_str)
            };
            let invites: Vec<String> = invite_raw
                .get_untracked()
                .split(|c| c == ',' || c == '\n')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let s = state.clone();
            leptos::task::spawn_local(async move {
                match s
                    .worker
                    .request(RequestKind::RoomCreate {
                        name,
                        topic,
                        invite_user_ids: invites,
                        is_direct: false,
                    })
                    .await
                {
                    Ok(ResponseData::RoomCreated(summary)) => {
                        let new_id = summary.room_id.clone();
                        s.rooms.update(|list| {
                            list.retain(|r| r.room_id != new_id);
                            list.insert(0, summary);
                        });
                        s.selected_room_id.set(Some(new_id.clone()));
                        show_create_modal.set(false);
                        room_name.set(String::new());
                        room_topic.set(String::new());
                        invite_raw.set(String::new());

                        if let Ok(ResponseData::RoomTimeline(page)) = s
                            .worker
                            .request(RequestKind::RoomSelect {
                                room_id: new_id,
                                limit: 50,
                            })
                            .await
                        {
                            s.replace_room_timeline(&page.room_id, page.messages, page.prev_batch);
                        }
                    }
                    Ok(_) => {}
                    Err(err) => create_error.set(Some(err.message)),
                }
                create_loading.set(false);
            });
        }
    };

    view! {
        <aside class="sidebar">
            <div class="sidebar-header">
                <div class="session-top">
                    <div style="min-width: 0;">
                        <div class="session-user">
                            {move || session_sig.get().map(|s| s.user_id).unwrap_or_default()}
                        </div>
                        <div class="session-device">
                            {move || {
                                session_sig.get().map(|s| {
                                    match s.ed25519_fingerprint {
                                        Some(fp) => {
                                            let short: String = fp.chars().take(19).collect();
                                            format!("{} · {}", s.device_id, short)
                                        }
                                        None => s.device_id,
                                    }
                                }).unwrap_or_default()
                            }}
                        </div>
                    </div>
                    <button
                        class="btn-secondary btn-sm"
                        on:click=on_logout
                    >
                        "Keluar"
                    </button>
                </div>

                <div class="sync-row">
                    <span>
                        {move || {
                            let st = sync_status_sig.get().state;
                            let (dot_cls, label) = match st {
                                SyncConnectionState::Connected => ("sync-dot sync-dot-connected", "Terhubung"),
                                SyncConnectionState::Syncing => ("sync-dot sync-dot-syncing", "Menyinkronkan..."),
                                SyncConnectionState::Reconnecting => ("sync-dot sync-dot-reconnecting", "Menyambung ulang..."),
                                SyncConnectionState::Stopped => ("sync-dot sync-dot-stopped", "Sync terhenti"),
                                SyncConnectionState::Idle => ("sync-dot sync-dot-syncing", "Siaga"),
                            };
                            view! {
                                <>
                                    <span class=dot_cls></span>
                                    {label}
                                </>
                            }
                        }}
                    </span>
                </div>
            </div>

            <div class="sidebar-actions">
                <button
                    class="btn-primary btn-sm"
                    style="flex: 1;"
                    disabled=move || tab_role_sig.get() != TabRole::Leader
                    on:click=move |_| {
                        create_error.set(None);
                        show_create_modal.set(true);
                    }
                >
                    "+ Room Baru"
                </button>
                <button
                    class="btn-secondary btn-sm"
                    on:click=move |_| import_modal_sig.set(true)
                >
                    "Impor Arsip"
                </button>
            </div>

            <div class="room-list">
                <Show when=move || {
                    rooms_sig
                        .get()
                        .iter()
                        .any(|r| r.membership == RoomMembershipKind::Invited)
                }>
                    <div>
                        <div class="sidebar-section-label">"Undangan Room"</div>
                        <For
                            each=move || {
                                rooms_sig
                                    .get()
                                    .into_iter()
                                    .filter(|r| r.membership == RoomMembershipKind::Invited)
                                    .collect::<Vec<_>>()
                            }
                            key=|r| r.room_id.clone()
                            children={
                                let join_cb = on_join_room.clone();
                                move |room| {
                                    let rid = room.room_id.clone();
                                    let rid_click = rid.clone();
                                    let join = join_cb.clone();
                                    view! {
                                        <div class="invite-card">
                                            <div style="min-width: 0; flex: 1;">
                                                <div class="room-name">{room.name}</div>
                                                <div class="room-preview">{rid.clone()}</div>
                                            </div>
                                            <button
                                                class="btn-primary btn-sm"
                                                disabled=move || {
                                                    joining_room_id.get().as_deref() == Some(&rid)
                                                        || tab_role_sig.get() != TabRole::Leader
                                                }
                                                on:click=move |_| join(rid_click.clone())
                                            >
                                                "Gabung"
                                            </button>
                                        </div>
                                    }
                                }
                            }
                        />
                    </div>
                </Show>

                <div class="sidebar-section-label">"Percakapan"</div>
                <Show
                    when=move || {
                        rooms_sig
                            .get()
                            .iter()
                            .any(|r| r.membership == RoomMembershipKind::Joined)
                    }
                    fallback=|| view! {
                        <div style="padding: 12px 10px; color: var(--text-muted); font-size: 12.5px;">
                            "Belum ada room. Buat room privat baru atau impor arsip WhatsApp/Telegram."
                        </div>
                    }
                >
                    <For
                        each=move || {
                            rooms_sig
                                .get()
                                .into_iter()
                                .filter(|r| r.membership == RoomMembershipKind::Joined)
                                .collect::<Vec<_>>()
                        }
                        key=|r| r.room_id.clone()
                        children={
                            let select_cb = on_select_room.clone();
                            move |room| {
                                let rid = room.room_id.clone();
                                let rid_active = rid.clone();
                                let rid_click = rid.clone();
                                let select = select_cb.clone();
                                let (dot_cls, _, badge_label) = trust_badge_info(room.trust_badge);
                                let preview = room
                                    .last_message_preview
                                    .unwrap_or_else(|| "Belum ada pesan".to_string());
                                let src_tag = if room.is_imported {
                                    Some(format!("Arsip · {}", import_source_label(room.import_source)))
                                } else {
                                    None
                                };

                                view! {
                                    <button
                                        class=move || {
                                            if selected_room_sig.get().as_deref() == Some(&rid_active) {
                                                "room-item active"
                                            } else {
                                                "room-item"
                                            }
                                        }
                                        on:click=move |_| select(rid_click.clone())
                                    >
                                        <div class="room-item-top">
                                            <div class="room-name-wrap">
                                                <span
                                                    class=format!("trust-dot {dot_cls}")
                                                    title=badge_label
                                                ></span>
                                                <span class="room-name">{room.name}</span>
                                            </div>
                                            {src_tag.map(|tag| view! {
                                                <span class="archive-tag">{tag}</span>
                                            })}
                                            {(room.unread_count > 0).then(|| view! {
                                                <span class="unread-count">{room.unread_count}</span>
                                            })}
                                        </div>
                                        <div class="room-preview">{preview}</div>
                                    </button>
                                }
                            }
                        }
                    />
                </Show>
            </div>

            {move || {
                show_create_modal.get().then(|| {
                    let submit = on_create_submit.clone();
                    view! {
                        <div class="modal-backdrop">
                            <div class="modal-card">
                                <h3 class="modal-title">"Buat Room Privat Terenkripsi"</h3>
                                {move || create_error.get().map(|e| view! {
                                    <div class="error-box">{e}</div>
                                })}
                                <form on:submit=submit>
                                    <div class="form-group">
                                        <label class="form-label">"Nama Room"</label>
                                        <input
                                            type="text"
                                            placeholder="misal: Tim Proyek"
                                            prop:value=move || room_name.get()
                                            on:input=move |ev| room_name.set(event_target_value(&ev))
                                            required=true
                                        />
                                    </div>
                                    <div class="form-group">
                                        <label class="form-label">"Topik (Opsional)"</label>
                                        <input
                                            type="text"
                                            prop:value=move || room_topic.get()
                                            on:input=move |ev| room_topic.set(event_target_value(&ev))
                                        />
                                    </div>
                                    <div class="form-group">
                                        <label class="form-label">"Undang Pengguna (Opsional)"</label>
                                        <input
                                            type="text"
                                            placeholder="@alice:domain.com, @bob:domain.com"
                                            prop:value=move || invite_raw.get()
                                            on:input=move |ev| invite_raw.set(event_target_value(&ev))
                                        />
                                        <div class="form-hint">"Pisahkan beberapa Matrix ID dengan koma."</div>
                                    </div>
                                    <div class="modal-actions">
                                        <button
                                            type="button"
                                            class="btn-secondary"
                                            on:click=move |_| show_create_modal.set(false)
                                        >
                                            "Batal"
                                        </button>
                                        <button
                                            type="submit"
                                            class="btn-primary"
                                            disabled=move || create_loading.get()
                                        >
                                            {move || if create_loading.get() { "Membuat..." } else { "Buat Room" }}
                                        </button>
                                    </div>
                                </form>
                            </div>
                        </div>
                    }
                })
            }}
        </aside>
    }
}
