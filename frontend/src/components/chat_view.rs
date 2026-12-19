use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use uuid::Uuid;
use worker_protocol::{MessageContentKind, RequestKind, ResponseData};

use crate::components::device_panel::DevicePanel;
use crate::components::trust_badge_info;
use crate::state::{
    format_datetime_dmy_hm, format_time_hhmm, import_source_label, AppState, KeyRequestStatus,
    OptimisticMessage, OptimisticStatus,
};
use crate::tab_leader::TabRole;

#[component]
pub fn ChatView(state: AppState) -> impl IntoView {
    let selected_room_sig = state.selected_room_id;
    let rooms_sig = state.rooms;
    let session_sig = state.session;
    let tab_role_sig = state.tab_role;
    let timeline_sig = state.timeline_by_room;
    let prev_batch_sig = state.prev_batch_by_room;
    let optimistic_sig = state.optimistic_by_room;
    let typing_sig = state.typing_by_room;

    let draft = RwSignal::new(String::new());
    let invite_user_id = RwSignal::new(String::new());
    let invite_busy = RwSignal::new(false);
    let invite_feedback = RwSignal::new(Option::<String>::None);
    let confirm_leave = RwSignal::new(false);
    let backfill_busy = RwSignal::new(false);
    let typing_active = RwSignal::new(false);
    let typing_gen = RwSignal::new(0u64);

    // Tahap 5: Device Panel + Key Request state
    let show_device_panel = RwSignal::new(false);
    let key_request_event_id = RwSignal::new(Option::<(String, String)>::None);

    Effect::new(move |_| {
        let _ = selected_room_sig.get();
        confirm_leave.set(false);
        invite_feedback.set(None);
    });

    let send_message = {
        let state = state.clone();
        move || {
            let Some(room_id) = selected_room_sig.get_untracked() else {
                return;
            };
            if tab_role_sig.get_untracked() != TabRole::Leader {
                return;
            }
            let body = draft.get_untracked();
            if body.trim().is_empty() {
                return;
            }
            draft.set(String::new());

            if typing_active.get_untracked() {
                typing_active.set(false);
                let s_t = state.clone();
                let rid_t = room_id.clone();
                leptos::task::spawn_local(async move {
                    let _ = s_t
                        .worker
                        .request(RequestKind::RoomSetTyping {
                            room_id: rid_t,
                            typing: false,
                        })
                        .await;
                });
            }

            let txn_id = Uuid::new_v4().to_string();
            let sender = session_sig
                .get_untracked()
                .map(|s| s.user_id)
                .unwrap_or_default();
            let now_ms = js_sys::Date::now() as i64;

            let opt_msg = OptimisticMessage {
                txn_id: txn_id.clone(),
                room_id: room_id.clone(),
                sender,
                body: body.clone(),
                timestamp_ms: now_ms,
                status: OptimisticStatus::Sending,
            };

            optimistic_sig.update(|map| {
                map.entry(room_id.clone()).or_default().push(opt_msg);
            });
            scroll_timeline_to_bottom();

            dispatch_send_text(state.clone(), room_id, body, txn_id);
        }
    };

    let on_draft_input = {
        let state = state.clone();
        move |ev: web_sys::Event| {
            let val = event_target_value(&ev);
            draft.set(val.clone());

            let Some(room_id) = selected_room_sig.get_untracked() else {
                return;
            };
            if tab_role_sig.get_untracked() != TabRole::Leader {
                return;
            }

            let has_text = !val.trim().is_empty();
            if has_text && !typing_active.get_untracked() {
                typing_active.set(true);
                let s = state.clone();
                let rid = room_id.clone();
                leptos::task::spawn_local(async move {
                    let _ = s
                        .worker
                        .request(RequestKind::RoomSetTyping {
                            room_id: rid,
                            typing: true,
                        })
                        .await;
                });
            }

            let gen = typing_gen.get_untracked().wrapping_add(1);
            typing_gen.set(gen);

            if has_text {
                let s = state.clone();
                let rid = room_id;
                leptos::task::spawn_local(async move {
                    TimeoutFuture::new(4000).await;
                    if typing_gen.get_untracked() == gen && typing_active.get_untracked() {
                        typing_active.set(false);
                        let _ = s
                            .worker
                            .request(RequestKind::RoomSetTyping {
                                room_id: rid,
                                typing: false,
                            })
                            .await;
                    }
                });
            } else if typing_active.get_untracked() {
                typing_active.set(false);
                let s = state.clone();
                leptos::task::spawn_local(async move {
                    let _ = s
                        .worker
                        .request(RequestKind::RoomSetTyping {
                            room_id,
                            typing: false,
                        })
                        .await;
                });
            }
        }
    };

    let on_invite_submit = {
        let state = state.clone();
        move |ev: web_sys::SubmitEvent| {
            ev.prevent_default();
            let Some(room_id) = selected_room_sig.get_untracked() else {
                return;
            };
            let uid = invite_user_id.get_untracked();
            if uid.trim().is_empty() || invite_busy.get_untracked() {
                return;
            }
            invite_busy.set(true);
            invite_feedback.set(None);

            let s = state.clone();
            leptos::task::spawn_local(async move {
                match s
                    .worker
                    .request(RequestKind::RoomInvite {
                        room_id,
                        user_id: uid,
                    })
                    .await
                {
                    Ok(_) => {
                        invite_user_id.set(String::new());
                        invite_feedback.set(Some("Undangan terkirim.".to_string()));
                    }
                    Err(err) => {
                        invite_feedback.set(Some(err.message));
                    }
                }
                invite_busy.set(false);
            });
        }
    };

    view! {
        <main class="chat-main">
            {move || {
                let Some(room_id) = selected_room_sig.get() else {
                    return view! {
                        <div class="chat-empty">
                            <h2 style="margin: 0 0 6px 0; color: var(--text-primary);">"Pilih Percakapan"</h2>
                            <p style="margin: 0; max-width: 380px;">
                                "Pilih room di sebelah kiri, buat room privat baru, atau impor arsip WhatsApp/Telegram."
                            </p>
                        </div>
                    }.into_any();
                };

                let room_opt = rooms_sig
                    .get()
                    .into_iter()
                    .find(|r| r.room_id == room_id);

                let Some(room) = room_opt else {
                    return view! {
                        <div class="chat-empty">"Room tidak ditemukan."</div>
                    }.into_any();
                };

                let (dot_cls, tag_cls, badge_label) = trust_badge_info(room.trust_badge);
                let is_read_only = room.is_imported || room.is_read_only;
                let source_label = import_source_label(room.import_source);
                let rid_backfill = room.room_id.clone();
                let rid_leave = room.room_id.clone();
                let rid_timeline = room.room_id.clone();
                let rid_opt = room.room_id.clone();
                let rid_typing = room.room_id.clone();
                let rid_keyrequest = room.room_id.clone();

                let send_btn = send_message.clone();
                let send_key = send_message.clone();
                let invite_submit = on_invite_submit.clone();
                let draft_input = on_draft_input.clone();
                let state_leave = state.clone();
                let state_backfill = state.clone();
                let state_retry = state.clone();

                view! {
                    <>
                        <header class="chat-header">
                            <div class="chat-header-title">
                                <h2 class="chat-room-title">
                                    <span>{room.name}</span>
                                    <span class=format!("trust-tag {tag_cls}")>
                                        <span class=format!("trust-dot {dot_cls}")></span>
                                        {badge_label}
                                    </span>
                                    {is_read_only.then(|| view! {
                                        <span class="archive-badge-header">
                                            {format!("Arsip Impor (Read-Only · {source_label})")}
                                        </span>
                                    })}
                                </h2>
                                {room.topic.map(|t| view! {
                                    <div class="chat-room-topic">{t}</div>
                                })}
                            </div>

                            <div class="chat-header-controls">
                                {(!is_read_only).then(|| view! {
                                    <form class="invite-inline" on:submit=invite_submit>
                                        <input
                                            type="text"
                                            placeholder="Undang @user:domain"
                                            prop:value=move || invite_user_id.get()
                                            disabled=move || tab_role_sig.get() != TabRole::Leader
                                            on:input=move |ev| invite_user_id.set(event_target_value(&ev))
                                        />
                                        <button
                                            type="submit"
                                            class="btn-secondary btn-sm"
                                            disabled=move || {
                                                invite_busy.get() || tab_role_sig.get() != TabRole::Leader
                                            }
                                        >
                                            "Undang"
                                        </button>
                                    </form>
                                })}

                                {move || {
                                    let s = state.clone();
                                    let rid = room.room_id.clone();
                                    view! {
                                        <button
                                            class="btn-secondary btn-sm"
                                            on:click=move |_| {
                                                state.open_device_panel(rid.clone());
                                                show_device_panel.set(true);
                                            }
                                        >
                                            "Perangkat & Verifikasi"
                                        </button>
                                    }
                                }}

                                {move || {
                                    let rid_l = rid_leave.clone();
                                    let s = state_leave.clone();
                                    if confirm_leave.get() {
                                        view! {
                                            <div style="display: flex; gap: 6px;">
                                                <button
                                                    class="btn-danger btn-sm"
                                                    on:click=move |_| {
                                                        let st = s.clone();
                                                        let rid_exec = rid_l.clone();
                                                        confirm_leave.set(false);
                                                        leptos::task::spawn_local(async move {
                                                            match st.worker.request(RequestKind::RoomLeave { room_id: rid_exec }).await {
                                                                Ok(ResponseData::Rooms(rooms)) => {
                                                                    st.rooms.set(rooms);
                                                                    st.selected_room_id.set(None);
                                                                }
                                                                Ok(_) => {}
                                                                Err(err) => st.global_error.set(Some(err.message)),
                                                            }
                                                        });
                                                    }
                                                >
                                                    "Konfirmasi Keluar"
                                                </button>
                                                <button
                                                    class="btn-secondary btn-sm"
                                                    on:click=move |_| confirm_leave.set(false)
                                                >
                                                    "Batal"
                                                </button>
                                            </div>
                                        }.into_any()
                                    } else {
                                        view! {
                                            <button
                                                class="btn-danger btn-sm"
                                                disabled=move || tab_role_sig.get() != TabRole::Leader
                                                on:click=move |_| confirm_leave.set(true)
                                            >
                                                "Keluar Room"
                                            </button>
                                        }.into_any()
                                    }
                                }}
                            </div>
                        </header>

                        {move || invite_feedback.get().map(|msg| view! {
                            <div class="banner banner-info" style="padding: 6px 18px;">
                                <span>{msg}</span>
                                <button
                                    class="btn-secondary btn-sm"
                                    on:click=move |_| invite_feedback.set(None)
                                >
                                    "OK"
                                </button>
                            </div>
                        })}

                        <div id="timeline-scroll" class="timeline-scroll">
                            {move || {
                                let prev = prev_batch_sig
                                    .get()
                                    .get(&rid_backfill)
                                    .cloned()
                                    .flatten();
                                let rid_req = rid_backfill.clone();
                                let s = state_backfill.clone();

                                prev.map(|tok| view! {
                                    <div class="backfill-wrap">
                                        <button
                                            class="btn-secondary btn-sm"
                                            disabled=move || {
                                                backfill_busy.get() || tab_role_sig.get() != TabRole::Leader
                                            }
                                            on:click=move |_| {
                                                if backfill_busy.get_untracked() {
                                                    return;
                                                }
                                                backfill_busy.set(true);
                                                let st = s.clone();
                                                let r = rid_req.clone();
                                                let t = tok.clone();
                                                leptos::task::spawn_local(async move {
                                                    match st.worker.request(RequestKind::RoomBackfill {
                                                        room_id: r,
                                                        from_token: Some(t),
                                                        limit: 40,
                                                    }).await {
                                                        Ok(ResponseData::RoomTimeline(page)) => {
                                                            st.prepend_backfill_messages(
                                                                &page.room_id,
                                                                page.messages,
                                                                page.prev_batch,
                                                            );
                                                        }
                                                        Ok(_) => {}
                                                        Err(err) => st.global_error.set(Some(err.message)),
                                                    }
                                                    backfill_busy.set(false);
                                                });
                                            }
                                        >
                                            {move || if backfill_busy.get() { "Memuat..." } else { "Muat Pesan Lama" }}
                                        </button>
                                    </div>
                                })
                            }}

                            <For
                                each=move || {
                                    timeline_sig
                                        .get()
                                        .get(&rid_timeline)
                                        .cloned()
                                        .unwrap_or_default()
                                }
                                key=|msg| msg.event_id.clone()
                                children=move |msg| {
                                    let own_uid = session_sig
                                        .get_untracked()
                                        .map(|s| s.user_id)
                                        .unwrap_or_default();
                                    let is_own = !msg.is_imported && msg.sender == own_uid;
                                    let is_system = matches!(msg.kind, MessageContentKind::System { .. });
                                    let row_class = if is_system {
                                        "msg-row system"
                                    } else if is_own {
                                        "msg-row own"
                                    } else {
                                        "msg-row peer"
                                    };
                                    let sender_label = msg
                                        .sender_display_name
                                        .unwrap_or_else(|| msg.sender.clone());
                                    let time_label = if msg.is_imported {
                                        format_datetime_dmy_hm(msg.timestamp_ms)
                                    } else {
                                        format_time_hhmm(msg.timestamp_ms)
                                    };
                                    let enc_label = if msg.is_encrypted { "E2EE" } else { "Polos" };
                                    let source_badge = if msg.is_imported {
                                        Some(import_source_label(msg.import_source))
                                    } else {
                                        None
                                    };

                                    view! {
                                        <div class=row_class>
                                            {(!is_own && !is_system).then(|| view! {
                                                <div class="msg-sender">
                                                    <span>{sender_label}</span>
                                                    {source_badge.map(|src| view! {
                                                        <span class="msg-source-tag">{src}</span>
                                                    })}
                                                </div>
                                            })}

                                            {match msg.kind {
                                                MessageContentKind::Text { body } => view! {
                                                    <div class="msg-bubble">{body}</div>
                                                }.into_any(),
                                                MessageContentKind::System { body } => view! {
                                                    <div class="msg-bubble">{body}</div>
                                                }.into_any(),
                                                MessageContentKind::UnableToDecrypt { reason } => view! {
                                                    <div class="msg-bubble msg-decrypt-warn">{reason}</div>
                                                    <button
                                                        class="btn-secondary btn-sm"
                                                        on:click=move |_| {
                                                            key_request_event_id.set(Some((
                                                                rid_keyrequest.clone(),
                                                                msg.event_id.clone(),
                                                            )));
                                                        }
                                                    >
                                                        "Minta Kunci Ulang"
                                                    </button>
                                                }.into_any(),
                                                MessageContentKind::Media { body, file_name, mime_type, .. } => view! {
                                                    <div class="msg-bubble">
                                                        {(!body.trim().is_empty()).then(|| view! {
                                                            <div style="margin-bottom: 6px;">{body}</div>
                                                        })}
                                                        <div class="msg-media-stub">
                                                            {format!("[Media Terenkripsi: {file_name} ({mime_type})] — Pratinjau media aktif di Tahap 4.")}
                                                        </div>
                                                    </div>
                                                }.into_any(),
                                            }}

                                            {(!is_system).then(|| view! {
                                                <div class="msg-meta">
                                                    <span>{time_label}</span>
                                                    <span>"·"</span>
                                                    <span>{enc_label}</span>
                                                </div>
                                            })}
                                        </div>
                                    }
                                }
                            />

                            <For
                                each=move || {
                                    optimistic_sig
                                        .get()
                                        .get(&rid_opt)
                                        .cloned()
                                        .unwrap_or_default()
                                }
                                key=|opt| opt.txn_id.clone()
                                children={
                                    let state_for_opt = state_retry.clone();
                                    move |opt| {
                                        let time_label = format_time_hhmm(opt.timestamp_ms);
                                        let s = state_for_opt.clone();
                                        let rid_retry = opt.room_id.clone();
                                        let txn_retry = opt.txn_id.clone();
                                        let body_retry = opt.body.clone();
                                        view! {
                                            <div class="msg-row own">
                                                <div class="msg-bubble">{opt.body}</div>
                                                {match opt.status {
                                                    OptimisticStatus::Sending => view! {
                                                        <div class="msg-meta">
                                                            <span>{time_label}</span>
                                                            <span>"· Mengirim..."</span>
                                                        </div>
                                                    }.into_any(),
                                                    OptimisticStatus::Failed { error } => view! {
                                                        <div class="msg-failed-bar">
                                                            <span>{format!("Gagal kirim: {error}")}</span>
                                                            <button
                                                                class="btn-secondary btn-sm"
                                                                on:click=move |_| {
                                                                    retry_optimistic(
                                                                        s.clone(),
                                                                        rid_retry.clone(),
                                                                        txn_retry.clone(),
                                                                        body_retry.clone(),
                                                                    );
                                                                }
                                                            >
                                                                "Coba Lagi"
                                                            </button>
                                                        </div>
                                                    }.into_any(),
                                                }}
                                            </div>
                                        }
                                    }
                                }
                            />
                        </div>

                        {if is_read_only {
                            view! {
                                <div class="readonly-composer-banner">
                                    {format!(
                                        "Room Arsip Impor ({source_label}) bersifat hanya-baca (Read-Only). Pesan diurutkan berdasarkan waktu asli percakapan."
                                    )}
                                </div>
                            }.into_any()
                        } else {
                            view! {
                                <>
                                    <div class="typing-bar">
                                        {move || {
                                            let own_uid = session_sig
                                                .get()
                                                .map(|s| s.user_id)
                                                .unwrap_or_default();
                                            let typers: Vec<String> = typing_sig
                                                .get()
                                                .get(&rid_typing)
                                                .cloned()
                                                .unwrap_or_default()
                                                .into_iter()
                                                .filter(|u| u != &own_uid)
                                                .collect();
                                            match typers.len() {
                                                0 => String::new(),
                                                1 => format!("{} sedang mengetik...", typers[0]),
                                                n => format!("{n} orang sedang mengetik..."),
                                            }
                                        }}
                                    </div>

                                    <div class="composer-wrap">
                                        <textarea
                                            class="composer-input"
                                            rows="1"
                                            placeholder=move || {
                                                if tab_role_sig.get() == TabRole::Leader {
                                                    "Ketik pesan terenkripsi... (Enter untuk kirim, Shift+Enter baris baru)"
                                                } else {
                                                    "Tab berstatus follower — klik 'Gunakan Tab Ini' untuk mengirim pesan."
                                                }
                                            }
                                            prop:value=move || draft.get()
                                            disabled=move || tab_role_sig.get() != TabRole::Leader
                                            on:input=draft_input
                                            on:keydown=move |ev: web_sys::KeyboardEvent| {
                                                if ev.key() == "Enter" && !ev.shift_key() {
                                                    ev.prevent_default();
                                                    send_key();
                                                }
                                            }
                                        ></textarea>
                                        <button
                                            class="btn-primary"
                                            disabled=move || {
                                                tab_role_sig.get() != TabRole::Leader || draft.get().trim().is_empty()
                                            }
                                            on:click=move |_| send_btn()
                                        >
                                            "Kirim"
                                        </button>
                                    </div>
                                </>
                            }.into_any()
                        }}
                    </>
                }.into_any()
            }}
        </main>

        {move || {
            if show_device_panel.get() {
                view! {
                    <DevicePanel state=state.clone() />
                }.into_any()
            } else {
                view! { <div></div> }.into_any()
            }
        }}

        // Effect: tangani KeyRequest dari tombol "Minta Kunci Ulang" pada UnableToDecrypt.
        // Setelah sukses, panggil RoomSelect ulang agar event yang sebelumnya
        // UnableToDecrypt dicoba dekripsi lagi di sync berikutnya.
        Effect::new(move |_| {
            if let Some((room_id, event_id)) = key_request_event_id.get() {
                let s = state.clone();
                let rid = room_id.clone();
                let eid = event_id.clone();
                leptos::task::spawn_local(async move {
                    match s
                        .worker
                        .request(RequestKind::KeyRequest {
                            room_id: rid.clone(),
                            event_id: eid.clone(),
                        })
                        .await
                    {
                        Ok(ResponseData::Ack {}) => {
                            s.set_key_request_status(KeyRequestStatus::Success);
                            // Panggil RoomSelect ulang untuk memicu refresh timeline
                            // dan mencoba dekripsi ulang event yang gagal sebelumnya.
                            let _ = s
                                .worker
                                .request(RequestKind::RoomSelect {
                                    room_id: rid,
                                    limit: 50,
                                })
                                .await;
                        }
                        Err(err) => {
                            s.set_key_request_status(KeyRequestStatus::Failed {
                                error: err.message,
                            });
                        }
                    }
                    key_request_event_id.set(None);
                });
            }
        });
    }
}

fn dispatch_send_text(state: AppState, room_id: String, body: String, txn_id: String) {
    leptos::task::spawn_local(async move {
        match state
            .worker
            .request(RequestKind::RoomSendText {
                room_id: room_id.clone(),
                body,
                txn_id: txn_id.clone(),
            })
            .await
        {
            Ok(ResponseData::MessageSent { .. }) => {}
            Ok(_) => {}
            Err(err) => {
                state.optimistic_by_room.update(|map| {
                    if let Some(list) = map.get_mut(&room_id) {
                        if let Some(item) = list.iter_mut().find(|m| m.txn_id == txn_id) {
                            item.status = OptimisticStatus::Failed { error: err.message };
                        }
                    }
                });
            }
        }
    });
}

fn retry_optimistic(state: AppState, room_id: String, txn_id: String, body: String) {
    state.optimistic_by_room.update(|map| {
        if let Some(list) = map.get_mut(&room_id) {
            if let Some(item) = list.iter_mut().find(|m| m.txn_id == txn_id) {
                item.status = OptimisticStatus::Sending;
            }
        }
    });
    dispatch_send_text(state, room_id, body, txn_id);
}

fn scroll_timeline_to_bottom() {
    leptos::task::spawn_local(async {
        TimeoutFuture::new(30).await;
        if let Some(el) = document().get_element_by_id("timeline-scroll") {
            el.set_scroll_top(el.scroll_height());
        }
    });
}
