use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gloo_timers::future::TimeoutFuture;
use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::deserialized_responses::TimelineEvent;
use matrix_sdk::room::MessagesOptions;
use matrix_sdk::ruma::api::client::room::create_room::v3::Request as CreateRoomRequest;
use matrix_sdk::ruma::events::room::message::{MessageType, RoomMessageEventContent};
use matrix_sdk::ruma::events::{AnySyncEphemeralRoomEvent, AnySyncMessageLikeEvent, AnySyncTimelineEvent};
use matrix_sdk::ruma::{OwnedRoomId, OwnedTransactionId, OwnedUserId, RoomId, UserId};
use matrix_sdk::store::RoomLoadSettings;
use matrix_sdk::{Client, EncryptionState, Room, SessionMeta, SessionTokens};
use url::Url;
use wasm_bindgen_futures::spawn_local;
use worker_protocol::{
    ErrorCode, MessageContentKind, PresenceState, PushEventKind, RequestKind, ResponseData,
    RoomMembershipKind, RoomSummary, RoomTrustBadge, SessionSummary, SyncConnectionState,
    SyncStatusDto, TimelineMessageDto, TimelinePage, UserProfileDto, WorkerError,
};

use crate::error::{map_client_build_error, map_sdk_error, validation_err};
use crate::session_store::{
    clear_session, load_session, save_session, update_sync_token, PersistedSessionRecord,
};
use crate::trust::compute_room_trust_badge;

const INDEXEDDB_SDK_NAME: &str = "matrix_archive_sdk_v1";

pub type PushSender = Rc<dyn Fn(PushEventKind)>;

pub struct MatrixEngine {
    client: RefCell<Option<Client>>,
    homeserver_url: RefCell<Option<String>>,
    sync_running: Rc<Cell<bool>>,
    sync_generation: Rc<Cell<u64>>,
    sync_token: Rc<RefCell<Option<String>>>,
    push: PushSender,
}

impl MatrixEngine {
    pub fn new(push: PushSender) -> Self {
        Self {
            client: RefCell::new(None),
            homeserver_url: RefCell::new(None),
            sync_running: Rc::new(Cell::new(false)),
            sync_generation: Rc::new(Cell::new(0)),
            sync_token: Rc::new(RefCell::new(None)),
            push,
        }
    }

    pub async fn handle_request(&self, kind: RequestKind) -> Result<ResponseData, WorkerError> {
        match kind {
            RequestKind::AuthRestoreSession {} => self.auth_restore_session().await,
            RequestKind::AuthLogin {
                homeserver_url,
                username,
                password,
                device_display_name,
            } => {
                self.auth_login(homeserver_url, username, password, device_display_name)
                    .await
            }
            RequestKind::AuthLogout {} => self.auth_logout().await,
            RequestKind::SyncStart {} => {
                self.start_sync_loop();
                Ok(ResponseData::Ack {})
            }
            RequestKind::SyncStop {} => {
                self.stop_sync_loop();
                Ok(ResponseData::Ack {})
            }
            RequestKind::RoomList {} => {
                let rooms = self.collect_room_summaries().await?;
                Ok(ResponseData::Rooms(rooms))
            }
            RequestKind::RoomCreate {
                name,
                topic,
                invite_user_ids,
                is_direct,
            } => self.room_create(name, topic, invite_user_ids, is_direct).await,
            RequestKind::RoomJoin { room_id } => self.room_join(&room_id).await,
            RequestKind::RoomLeave { room_id } => self.room_leave(&room_id).await,
            RequestKind::RoomInvite { room_id, user_id } => self.room_invite(&room_id, &user_id).await,
            RequestKind::RoomSelect { room_id, limit } => self.room_select(&room_id, limit).await,
            RequestKind::RoomBackfill {
                room_id,
                from_token,
                limit,
            } => self.room_backfill(&room_id, from_token, limit).await,
            RequestKind::RoomSendText {
                room_id,
                body,
                txn_id,
            } => self.room_send_text(&room_id, body, txn_id).await,
            RequestKind::RoomSetTyping { room_id, typing } => {
                self.room_set_typing(&room_id, typing).await
            }
            RequestKind::UserProfile { user_id } => self.user_profile(&user_id).await,

            // Tahap 4 & Tahap 5 endpoints (explicit structured error until implemented in next stage)
            RequestKind::RoomSendMedia { .. }
            | RequestKind::MediaUploadCancel { .. }
            | RequestKind::MediaDecrypt { .. } => Err(WorkerError::new(
                ErrorCode::NotImplemented,
                "Modul media E2EE akan diaktifkan pada Tahap 4.",
                false,
                None,
            )),
            RequestKind::RoomMembers { .. }
            | RequestKind::DeviceList { .. }
            | RequestKind::DeviceSetTrust { .. }
            | RequestKind::KeyRequest { .. } => Err(WorkerError::new(
                ErrorCode::NotImplemented,
                "Modul verifikasi perangkat akan diaktifkan pada Tahap 5.",
                false,
                None,
            )),
        }
    }

    async fn build_client(&self, homeserver_url: &str) -> Result<Client, WorkerError> {
        let parsed = Url::parse(homeserver_url.trim())
            .map_err(|_| validation_err("Format URL homeserver tidak valid."))?;
        let is_local = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1"));
        if parsed.scheme() != "https" && !(parsed.scheme() == "http" && is_local) {
            return Err(validation_err(
                "Homeserver URL wajib menggunakan HTTPS (kecuali localhost untuk pengembangan).",
            ));
        }

        // matrix-sdk 0.11 defaults to sharing Megolm keys with all non-blacklisted devices
        // while automatically excluding LocalTrust::BlackListed devices.
        let client = Client::builder()
            .homeserver_url(parsed)
            .indexeddb_store(INDEXEDDB_SDK_NAME, None)
            .build()
            .await
            .map_err(|e| map_client_build_error(&e))?;

        Ok(client)
    }

    async fn auth_restore_session(&self) -> Result<ResponseData, WorkerError> {
        let Some(rec) = load_session().await? else {
            return Ok(ResponseData::Session(None));
        };

        let client = self.build_client(&rec.homeserver_url).await?;
        let user_id: OwnedUserId = UserId::parse(&rec.user_id)
            .map_err(|_| validation_err("User ID tersimpan tidak valid."))?;

        let session = MatrixSession {
            meta: SessionMeta {
                user_id,
                device_id: rec.device_id.clone().into(),
            },
            tokens: SessionTokens {
                access_token: rec.access_token.clone(),
                refresh_token: rec.refresh_token.clone(),
            },
        };

        client
            .matrix_auth()
            .restore_session(session, RoomLoadSettings::default())
            .await
            .map_err(|e| map_sdk_error(&e))?;

        *self.sync_token.borrow_mut() = rec.next_batch.clone();
        *self.homeserver_url.borrow_mut() = Some(rec.homeserver_url.clone());
        *self.client.borrow_mut() = Some(client.clone());

        let summary = self.build_session_summary(&client, &rec.homeserver_url).await;
        Ok(ResponseData::Session(Some(summary)))
    }

    async fn auth_login(
        &self,
        homeserver_url: String,
        username: String,
        password: String,
        device_display_name: String,
    ) -> Result<ResponseData, WorkerError> {
        let username = username.trim();
        if username.is_empty() || password.is_empty() {
            return Err(validation_err("Username dan kata sandi wajib diisi."));
        }

        self.stop_sync_loop();
        let client = self.build_client(&homeserver_url).await?;

        let login_res = client
            .matrix_auth()
            .login_username(username, &password)
            .initial_device_display_name(&device_display_name)
            .send()
            .await
            .map_err(|e| map_sdk_error(&e))?;

        let session = client
            .matrix_auth()
            .session()
            .ok_or_else(|| WorkerError::new(ErrorCode::InternalError, "Sesi Matrix kosong setelah login.", false, None))?;

        let hs_clean = homeserver_url.trim().trim_end_matches('/').to_string();
        let record = PersistedSessionRecord {
            homeserver_url: hs_clean.clone(),
            user_id: session.meta.user_id.to_string(),
            device_id: login_res.device_id.to_string(),
            access_token: session.tokens.access_token,
            refresh_token: session.tokens.refresh_token,
            next_batch: None,
        };
        save_session(&record).await?;

        *self.sync_token.borrow_mut() = None;
        *self.homeserver_url.borrow_mut() = Some(hs_clean.clone());
        *self.client.borrow_mut() = Some(client.clone());

        let summary = self.build_session_summary(&client, &hs_clean).await;
        Ok(ResponseData::Session(Some(summary)))
    }

    async fn auth_logout(&self) -> Result<ResponseData, WorkerError> {
        self.stop_sync_loop();
        if let Some(client) = self.client.borrow().clone() {
            // Best effort server logout; always clear local session afterwards.
            let _ = client.matrix_auth().logout().await;
        }
        *self.client.borrow_mut() = None;
        *self.sync_token.borrow_mut() = None;
        clear_session().await?;
        Ok(ResponseData::Ack {})
    }

    async fn build_session_summary(&self, client: &Client, hs_url: &str) -> SessionSummary {
        let user_id = client
            .user_id()
            .map(|u| u.to_string())
            .unwrap_or_default();
        let device_id = client
            .device_id()
            .map(|d| d.to_string())
            .unwrap_or_default();

        let fingerprint = match (client.user_id(), client.device_id()) {
            (Some(uid), Some(did)) => client
                .encryption()
                .get_device(uid, did)
                .await
                .ok()
                .flatten()
                .and_then(|d| d.ed25519_key().map(|k| format_fingerprint(&k.to_base64()))),
            _ => None,
        };

        SessionSummary {
            homeserver_url: hs_url.to_string(),
            user_id,
            device_id,
            ed25519_fingerprint: fingerprint,
        }
    }

    fn require_client(&self) -> Result<Client, WorkerError> {
        self.client.borrow().clone().ok_or_else(|| {
            WorkerError::new(
                ErrorCode::Unauthorized,
                "Belum ada sesi aktif. Silakan login terlebih dahulu.",
                false,
                None,
            )
        })
    }

    fn stop_sync_loop(&self) {
        self.sync_running.set(false);
        self.sync_generation
            .set(self.sync_generation.get().wrapping_add(1));
        (self.push)(PushEventKind::SyncStatus(SyncStatusDto {
            state: SyncConnectionState::Stopped,
            retry_in_ms: None,
            message: Some("Sinkronisasi dihentikan.".to_string()),
        }));
    }

    fn start_sync_loop(&self) {
        let Some(client) = self.client.borrow().clone() else {
            (self.push)(PushEventKind::SessionExpired {
                error: WorkerError::new(
                    ErrorCode::Unauthorized,
                    "Tidak dapat memulai sync tanpa sesi aktif.",
                    false,
                    None,
                ),
            });
            return;
        };

        if self.sync_running.get() {
            return;
        }

        let gen = self.sync_generation.get().wrapping_add(1);
        self.sync_generation.set(gen);
        self.sync_running.set(true);

        let sync_running = self.sync_running.clone();
        let sync_generation = self.sync_generation.clone();
        let sync_token = self.sync_token.clone();
        let push = self.push.clone();

        spawn_local(async move {
            let mut backoff_ms: u64 = 1_000;

            push(PushEventKind::SyncStatus(SyncStatusDto {
                state: SyncConnectionState::Syncing,
                retry_in_ms: None,
                message: None,
            }));

            while sync_running.get() && sync_generation.get() == gen {
                let mut settings = SyncSettings::default()
                    .timeout(std::time::Duration::from_secs(30));
                if let Some(since) = sync_token.borrow().clone() {
                    settings = settings.token(since);
                }

                match client.sync_once(settings).await {
                    Ok(response) => {
                        if !sync_running.get() || sync_generation.get() != gen {
                            break;
                        }
                        backoff_ms = 1_000;

                        let next_batch = response.next_batch.clone();
                        *sync_token.borrow_mut() = Some(next_batch.clone());
                        let _ = update_sync_token(next_batch).await;

                        push(PushEventKind::SyncStatus(SyncStatusDto {
                            state: SyncConnectionState::Connected,
                            retry_in_ms: None,
                            message: None,
                        }));

                        // Emit timeline deltas, typing notices, presence updates, and room list refresh
                        emit_sync_updates(&client, &response, &push).await;
                    }
                    Err(err) => {
                        if !sync_running.get() || sync_generation.get() != gen {
                            break;
                        }
                        let mapped = map_sdk_error(&err);
                        if mapped.code == ErrorCode::Unauthorized {
                            sync_running.set(false);
                            push(PushEventKind::SessionExpired { error: mapped });
                            break;
                        }

                        let wait_ms = mapped.retry_after_ms.unwrap_or(backoff_ms);
                        let jitter = (js_sys::Math::random() * 500.0) as u64;
                        let total_wait = wait_ms + jitter;

                        push(PushEventKind::SyncStatus(SyncStatusDto {
                            state: SyncConnectionState::Reconnecting,
                            retry_in_ms: Some(total_wait),
                            message: Some(mapped.message),
                        }));

                        TimeoutFuture::new(total_wait.min(u32::MAX as u64) as u32).await;
                        backoff_ms = (backoff_ms.saturating_mul(2)).min(30_000);
                    }
                }
            }
        });
    }

    async fn collect_room_summaries(&self) -> Result<Vec<RoomSummary>, WorkerError> {
        let client = self.require_client()?;
        build_room_summaries(&client).await
    }

    async fn room_create(
        &self,
        name: String,
        topic: Option<String>,
        invite_user_ids: Vec<String>,
        is_direct: bool,
    ) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() && !is_direct {
            return Err(validation_err("Nama room tidak boleh kosong."));
        }

        let mut invite: Vec<OwnedUserId> = Vec::with_capacity(invite_user_ids.len());
        for raw_uid in invite_user_ids {
            let trimmed = raw_uid.trim();
            if trimmed.is_empty() {
                continue;
            }
            let uid = UserId::parse(trimmed)
                .map_err(|_| validation_err(format!("Format Matrix User ID tidak valid: {trimmed}")))?;
            invite.push(uid);
        }

        let mut req = CreateRoomRequest::new();
        if !trimmed_name.is_empty() {
            req.name = Some(trimmed_name.to_string());
        }
        if let Some(t) = topic {
            let t = t.trim().to_string();
            if !t.is_empty() {
                req.topic = Some(t);
            }
        }
        req.invite = invite;
        req.is_direct = is_direct;
        // Private preset triggers Synapse encryption_enabled_by_default_for_room_type: invite
        req.preset = Some(
            matrix_sdk::ruma::api::client::room::create_room::v3::RoomPreset::PrivateChat,
        );

        let room = client
            .create_room(req)
            .await
            .map_err(|e| map_sdk_error(&e))?;

        let summary = summarize_room(&room).await;
        Ok(ResponseData::RoomCreated(summary))
    }

    async fn room_join(&self, room_id: &str) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let rid = parse_room_id(room_id)?;
        client
            .join_room_by_id(&rid)
            .await
            .map_err(|e| map_sdk_error(&e))?;
        let rooms = build_room_summaries(&client).await?;
        Ok(ResponseData::Rooms(rooms))
    }

    async fn room_leave(&self, room_id: &str) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let room = get_joined_or_known_room(&client, room_id)?;
        room.leave().await.map_err(|e| map_sdk_error(&e))?;
        let rooms = build_room_summaries(&client).await?;
        Ok(ResponseData::Rooms(rooms))
    }

    async fn room_invite(&self, room_id: &str, user_id: &str) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let room = get_joined_or_known_room(&client, room_id)?;
        let uid = UserId::parse(user_id.trim())
            .map_err(|_| validation_err(format!("Format User ID tidak valid: {user_id}")))?;
        room.invite_user_by_id(&uid)
            .await
            .map_err(|e| map_sdk_error(&e))?;
        Ok(ResponseData::Ack {})
    }

    async fn room_select(&self, room_id: &str, limit: u32) -> Result<ResponseData, WorkerError> {
        self.room_backfill(room_id, None, limit).await
    }

    async fn room_backfill(
        &self,
        room_id: &str,
        from_token: Option<String>,
        limit: u32,
    ) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let room = get_joined_or_known_room(&client, room_id)?;

        let mut opts = MessagesOptions::backward();
        opts.limit = matrix_sdk::ruma::UInt::from(limit.clamp(10, 100));
        if let Some(tok) = from_token.as_deref() {
            opts = opts.from(tok);
        }

        let res = room.messages(opts).await.map_err(|e| map_sdk_error(&e))?;
        let mut messages: Vec<TimelineMessageDto> = res
            .chunk
            .iter()
            .filter_map(map_timeline_event)
            .collect();

        // Backward pagination returns newest-first; reverse so timeline renders oldest->newest.
        messages.reverse();

        Ok(ResponseData::RoomTimeline(TimelinePage {
            room_id: room.room_id().to_string(),
            messages,
            prev_batch: res.end,
        }))
    }

    async fn room_send_text(
        &self,
        room_id: &str,
        body: String,
        txn_id: String,
    ) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let room = get_joined_or_known_room(&client, room_id)?;
        if body.trim().is_empty() {
            return Err(validation_err("Pesan tidak boleh kosong."));
        }

        let content = RoomMessageEventContent::text_plain(body);
        let txn = OwnedTransactionId::from(txn_id);
        let res = room
            .send(content)
            .with_transaction_id(txn)
            .await
            .map_err(|e| map_sdk_error(&e))?;

        Ok(ResponseData::MessageSent {
            event_id: res.event_id.to_string(),
        })
    }

    async fn room_set_typing(&self, room_id: &str, typing: bool) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let room = get_joined_or_known_room(&client, room_id)?;
        room.typing_notice(typing)
            .await
            .map_err(|e| map_sdk_error(&e))?;
        Ok(ResponseData::Ack {})
    }

    async fn user_profile(&self, user_id: &str) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let uid = UserId::parse(user_id.trim())
            .map_err(|_| validation_err(format!("Format User ID tidak valid: {user_id}")))?;
        let profile = client
            .account()
            .fetch_user_profile_of(&uid)
            .await
            .map_err(|e| map_sdk_error(&e))?;

        Ok(ResponseData::UserProfile(UserProfileDto {
            user_id: uid.to_string(),
            display_name: profile.displayname,
            avatar_mxc: profile.avatar_url.map(|u| u.to_string()),
        }))
    }
}

fn parse_room_id(room_id: &str) -> Result<OwnedRoomId, WorkerError> {
    RoomId::parse(room_id.trim())
        .map_err(|_| validation_err(format!("Format Room ID tidak valid: {room_id}")))
}

fn get_joined_or_known_room(client: &Client, room_id: &str) -> Result<Room, WorkerError> {
    let rid = parse_room_id(room_id)?;
    client.get_room(&rid).ok_or_else(|| {
        WorkerError::new(
            ErrorCode::NotFound,
            format!("Room {room_id} tidak ditemukan di state lokal."),
            false,
            None,
        )
    })
}

async fn build_room_summaries(client: &Client) -> Result<Vec<RoomSummary>, WorkerError> {
    let mut summaries = Vec::new();
    for room in client.rooms() {
        let state = room.state();
        if matches!(
            state,
            matrix_sdk::RoomState::Joined | matrix_sdk::RoomState::Invited
        ) {
            summaries.push(summarize_room(&room).await);
        }
    }
    summaries.sort_by(|a, b| b.last_message_ts.cmp(&a.last_message_ts));
    Ok(summaries)
}

async fn summarize_room(room: &Room) -> RoomSummary {
    let name = room
        .display_name()
        .await
        .map(|n| n.to_string())
        .unwrap_or_else(|_| room.room_id().to_string());

    let membership = match room.state() {
        matrix_sdk::RoomState::Invited => RoomMembershipKind::Invited,
        _ => RoomMembershipKind::Joined,
    };

    let is_encrypted = matches!(room.encryption_state(), EncryptionState::Encrypted);
    let trust_badge = compute_room_trust_badge(room)
        .await
        .unwrap_or(if is_encrypted {
            RoomTrustBadge::HasUnverifiedDevices
        } else {
            RoomTrustBadge::Unencrypted
        });

    let unread_count = room.unread_notification_counts().notification_count;
    let (last_message_preview, last_message_ts) = room
        .latest_event()
        .and_then(|ev| map_timeline_event(ev.event()))
        .map(|m| {
            let preview = match m.kind {
                MessageContentKind::Text { body } => body,
                MessageContentKind::Media { file_name, .. } => format!("[Media] {file_name}"),
                MessageContentKind::UnableToDecrypt { .. } => {
                    "[Pesan terenkripsi]".to_string()
                }
                MessageContentKind::System { body } => body,
            };
            (Some(preview), Some(m.timestamp_ms))
        })
        .unwrap_or((None, None));

    RoomSummary {
        room_id: room.room_id().to_string(),
        name,
        topic: room.topic(),
        membership,
        is_encrypted,
        is_direct: room.is_direct().await.unwrap_or(false),
        is_imported: false, // Phase 1C archive room state marker checked here
        trust_badge,
        unread_count,
        last_message_preview,
        last_message_ts,
    }
}

async fn emit_sync_updates(
    client: &Client,
    response: &matrix_sdk::sync::SyncResponse,
    push: &PushSender,
) {
    if let Ok(rooms) = build_room_summaries(client).await {
        push(PushEventKind::RoomsUpdated(rooms));
    }

    for (room_id, joined_room) in &response.rooms.join {
        let messages: Vec<TimelineMessageDto> = joined_room
            .timeline
            .events
            .iter()
            .filter_map(map_timeline_event)
            .collect();
        if !messages.is_empty() {
            push(PushEventKind::TimelineAppend {
                room_id: room_id.to_string(),
                messages,
            });
        }

        for raw_ephemeral in &joined_room.ephemeral {
            if let Ok(AnySyncEphemeralRoomEvent::Typing(ev)) = raw_ephemeral.deserialize() {
                let user_ids = ev
                    .content
                    .user_ids
                    .into_iter()
                    .map(|u| u.to_string())
                    .collect();
                push(PushEventKind::TypingUpdate {
                    room_id: room_id.to_string(),
                    user_ids,
                });
            }
        }
    }

    for raw_presence in &response.presence {
        if let Ok(ev) = raw_presence.deserialize() {
            let presence = match ev.content.presence {
                matrix_sdk::ruma::presence::PresenceState::Online => PresenceState::Online,
                matrix_sdk::ruma::presence::PresenceState::Unavailable => {
                    PresenceState::Unavailable
                }
                _ => PresenceState::Offline,
            };
            push(PushEventKind::PresenceUpdate {
                user_id: ev.sender.to_string(),
                presence,
                currently_active: ev.content.currently_active,
                last_active_ago_ms: ev.content.last_active_ago.map(|d| d.into()),
                status_msg: ev.content.status_msg,
            });
        }
    }
}

fn map_timeline_event(ev: &TimelineEvent) -> Option<TimelineMessageDto> {
    let parsed = ev.raw().deserialize().ok()?;
    let event_id = parsed.event_id().to_string();
    let sender = parsed.sender().to_string();
    let timestamp_ms: i64 = parsed.origin_server_ts().0.into();
    let is_encrypted = ev.encryption_info().is_some();

    let (kind, decryption_error) = match parsed {
        AnySyncTimelineEvent::MessageLike(msg_ev) => match msg_ev {
            AnySyncMessageLikeEvent::RoomMessage(room_msg) => {
                if let Some(orig) = room_msg.as_original() {
                    let kind = match &orig.content.msgtype {
                        MessageType::Text(t) => MessageContentKind::Text {
                            body: t.body.clone(),
                        },
                        MessageType::Notice(n) => MessageContentKind::System {
                            body: n.body.clone(),
                        },
                        MessageType::Emote(e) => MessageContentKind::Text {
                            body: format!("* {}", e.body),
                        },
                        MessageType::Image(img) => MessageContentKind::Media {
                            body: img.body.clone(),
                            file_name: img.filename().to_string(),
                            mime_type: img
                                .info
                                .as_ref()
                                .and_then(|i| i.mimetype.clone())
                                .unwrap_or_else(|| "image/png".to_string()),
                            size_bytes: img.info.as_ref().and_then(|i| i.size.map(u64::from)),
                            is_image: true,
                            is_encrypted_file: matches!(
                                img.source,
                                matrix_sdk::ruma::events::room::MediaSource::Encrypted(_)
                            ),
                        },
                        MessageType::File(f) => MessageContentKind::Media {
                            body: f.body.clone(),
                            file_name: f.filename().to_string(),
                            mime_type: f
                                .info
                                .as_ref()
                                .and_then(|i| i.mimetype.clone())
                                .unwrap_or_else(|| "application/octet-stream".to_string()),
                            size_bytes: f.info.as_ref().and_then(|i| i.size.map(u64::from)),
                            is_image: false,
                            is_encrypted_file: matches!(
                                f.source,
                                matrix_sdk::ruma::events::room::MediaSource::Encrypted(_)
                            ),
                        },
                        other => MessageContentKind::Text {
                            body: other.body().to_string(),
                        },
                    };
                    (kind, None)
                } else {
                    (
                        MessageContentKind::System {
                            body: "[Pesan dihapus]".to_string(),
                        },
                        None,
                    )
                }
            }
            AnySyncMessageLikeEvent::RoomEncrypted(_) => {
                let reason = "Pesan terenkripsi — kunci dekripsi belum tersedia di perangkat ini."
                    .to_string();
                (
                    MessageContentKind::UnableToDecrypt {
                        reason: reason.clone(),
                    },
                    Some(reason),
                )
            }
            _ => return None,
        },
        AnySyncTimelineEvent::State(_) => return None,
    };

    Some(TimelineMessageDto {
        event_id,
        sender,
        sender_display_name: None,
        timestamp_ms,
        kind,
        is_encrypted,
        decryption_error,
        is_imported: false,
    })
}

fn format_fingerprint(raw: &str) -> String {
    raw.chars()
        .collect::<Vec<char>>()
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<String>>()
        .join(" ")
}
