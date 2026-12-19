use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gloo_timers::future::TimeoutFuture;
use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::deserialized_responses::{RawAnySyncOrStrippedState, TimelineEvent};
use matrix_sdk::encryption::LocalTrust;
use matrix_sdk::room::MessagesOptions;
use matrix_sdk::ruma::api::client::room::create_room::v3::Request as CreateRoomRequest;
use matrix_sdk::ruma::api::client::to_device::send_event_to_device::v3::Request as ToDeviceSendRequest;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::room::message::{MessageType, RoomMessageEventContent};
use matrix_sdk::ruma::events::room::EncryptedFile;
use matrix_sdk::ruma::events::{
    AnySyncEphemeralRoomEvent, AnySyncMessageLikeEvent, AnySyncTimelineEvent, StateEventType,
    ToDeviceEventType,
};
use matrix_sdk::ruma::events::room_key_request::{
    Action, RequestedKeyInfo, ToDeviceRoomKeyRequestEventContent,
};
use matrix_sdk::ruma::{
    EventEncryptionAlgorithm, OwnedDeviceId, OwnedEventId, OwnedRoomId, OwnedTransactionId,
    OwnedUserId, RoomId, UserId,
};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::to_device::DeviceIdOrAllDevices;
use matrix_sdk::store::RoomLoadSettings;
use matrix_sdk::{Client, EncryptionState, Room, RoomMemberships, SessionMeta, SessionTokens};
use serde::Deserialize;
use url::Url;
use wasm_bindgen_futures::spawn_local;
use worker_protocol::{
    DeviceInfoDto, DeviceTrustInput, DeviceTrustState, ErrorCode, ImportPhase, ImportSource,
    ImportedEventDto, ImportedEventKindDto, MemberWithDevices, MessageContentKind, PresenceState,
    PushEventKind, RequestKind, ResponseData, RoomMembershipKind, RoomSummary, RoomTrustBadge,
    SessionSummary, SyncConnectionState, SyncStatusDto, TimelineMessageDto, TimelinePage,
    UserProfileDto, WorkerError, CHAT_MEDIA_MAX_BYTES,
};

use crate::error::{map_client_build_error, map_crypto_store_error, map_http_error, map_sdk_error, validation_err};
use crate::session_store::{
    clear_session, load_session, save_session, update_sync_token, PersistedSessionRecord,
};
use crate::trust::compute_room_trust_badge;

const INDEXEDDB_SDK_NAME: &str = "matrix_archive_sdk_v1";
const IMPORTED_STATE_EVENT_TYPE: &str = "com.matrix_archive.imported";
const IMPORT_META_FIELD: &str = "com.matrix_archive.import_meta";

pub type PushSender = Rc<dyn Fn(PushEventKind)>;

#[derive(Debug, Clone)]
struct ImportedRoomState {
    source: Option<ImportSource>,
    read_only: bool,
}

#[derive(Debug, Deserialize)]
struct ImportEventMetaPayload {
    original_sender: Option<String>,
    original_ts: Option<i64>,
    source: Option<ImportSource>,
    raw_body: Option<String>,
}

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

    pub async fn handle_request(
        &self,
        kind: RequestKind,
        buffers: Vec<Vec<u8>>,
    ) -> Result<ResponseData, WorkerError> {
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

            RequestKind::ImportCreateRoom {
                chat_name,
                source,
                topic,
            } => self.import_create_room(chat_name, source, topic).await,
            RequestKind::ImportSendBatch {
                job_id,
                room_id,
                source,
                total_events,
                base_sent,
                events,
            } => {
                self.import_send_batch(job_id, room_id, source, total_events, base_sent, events, buffers)
                    .await
            }

            // Tahap 4 endpoints (belum diimplementasi)
            RequestKind::RoomSendMedia { .. }
            | RequestKind::MediaUploadCancel { .. }
            | RequestKind::MediaDecrypt { .. } => Err(WorkerError::new(
                ErrorCode::NotImplemented,
                "Modul media E2EE interaktif akan diaktifkan pada Tahap 4.",
                false,
                None,
            )),

            // Tahap 5 endpoints: verifikasi perangkat & key request
            RequestKind::RoomMembers { room_id } => self.room_members(&room_id).await,
            RequestKind::DeviceList { user_ids } => self.device_list(user_ids).await,
            RequestKind::DeviceSetTrust {
                user_id,
                device_id,
                trust,
            } => self.device_set_trust(&user_id, &device_id, trust).await,
            RequestKind::KeyRequest { room_id, event_id } => {
                self.key_request(&room_id, &event_id).await
            }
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
            .restore_session(session, RoomLoadSettings::All)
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

    // Parse invite IDs
    let mut invite: Vec<OwnedUserId> = Vec::with_capacity(invite_user_ids.len());
    for raw_uid in &invite_user_ids {
        let trimmed = raw_uid.trim();
        if trimmed.is_empty() {
            continue;
        }
        let uid = UserId::parse(trimmed).map_err(|_| {
            validation_err(format!("Format Matrix User ID tidak valid: {trimmed}"))
        })?;
        invite.push(uid);
    }

    // DM flow: require exactly 1 invite target, dedupe existing DM, use TrustedPrivateChat
    if is_direct {
        if invite.len() != 1 {
            return Err(validation_err(
                "Chat Langsung (DM) membutuhkan tepat satu Matrix ID tujuan.",
            ));
        }
        let target = invite[0].clone();
        let own_uid = client
            .user_id()
            .ok_or_else(|| validation_err("Sesi Matrix tidak memiliki user_id."))?
            .to_owned();

        // Cari room DM 1:1 yang sudah ada dengan target ini
        if let Some(existing) = Self::find_existing_dm(&client, &own_uid, &target).await {
            let summary = summarize_room(&existing).await;
            return Ok(ResponseData::RoomCreated(summary));
        }

        let mut req = CreateRoomRequest::new();
        req.name = None; // DM biasanya tanpa nama; Synapse pakai display name target
        req.topic = None;
        req.invite = vec![target.clone()];
        req.is_direct = true;
        req.preset = Some(
            matrix_sdk::ruma::api::client::room::create_room::v3::RoomPreset::TrustedPrivateChat,
        );

        let room = client
            .create_room(req)
            .await
            .map_err(|e| map_sdk_error(&e))?;

        let summary = summarize_room(&room).await;
        return Ok(ResponseData::RoomCreated(summary));
    }

    // Regular group room flow (seperti sebelumnya)
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err(validation_err("Nama room tidak boleh kosong."));
    }

    let mut req = CreateRoomRequest::new();
    req.name = Some(trimmed_name.to_string());
    if let Some(t) = topic {
        let t = t.trim().to_string();
        if !t.is_empty() {
            req.topic = Some(t);
        }
    }
    req.invite = invite;
    req.is_direct = false;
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

    async fn import_create_room(
        &self,
        chat_name: String,
        source: ImportSource,
        topic: Option<String>,
    ) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let clean_name = chat_name.trim();
        let display_name = if clean_name.is_empty() {
            format!("[{}] Arsip", source.label())
        } else {
            format!("[{}] {}", source.label(), clean_name)
        };

        let mut req = CreateRoomRequest::new();
        req.name = Some(display_name);
        req.topic = Some(
            topic
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| {
                    format!("Arsip riwayat impor {} (Read-Only)", source.label())
                }),
        );
        req.is_direct = false;
        req.preset = Some(
            matrix_sdk::ruma::api::client::room::create_room::v3::RoomPreset::PrivateChat,
        );

        let room = client
            .create_room(req)
            .await
            .map_err(|e| map_sdk_error(&e))?;

        // Guarantee room is E2EE before any imported state/message events are written
        ensure_room_encrypted(&room).await?;

        let state_payload = serde_json::json!({
            "imported": true,
            "source": source,
            "read_only": true,
            "original_chat_name": clean_name,
        });
        send_raw_state_json(&room, IMPORTED_STATE_EVENT_TYPE, "", state_payload).await?;

        let summary = summarize_room(&room).await;
        Ok(ResponseData::RoomCreated(summary))
    }

    #[allow(clippy::too_many_arguments)]
    async fn import_send_batch(
        &self,
        job_id: String,
        room_id: String,
        source: ImportSource,
        total_events: u32,
        base_sent: u32,
        events: Vec<ImportedEventDto>,
        mut buffers: Vec<Vec<u8>>,
    ) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let room = get_joined_or_known_room(&client, &room_id)?;
        ensure_room_encrypted(&room).await?;

        let mut sent: u32 = 0;
        let mut failed: u32 = 0;
        let mut errors: Vec<String> = Vec::new();

        for ev in events {
            let result = self
                .send_single_imported_event(&client, &room, source, &ev, &mut buffers)
                .await;
            match result {
                Ok(()) => {
                    sent += 1;
                }
                Err(err) => {
                    failed += 1;
                    if errors.len() < 10 {
                        errors.push(format!("{}: {}", ev.original_sender, err.message));
                    }
                }
            }

            (self.push)(PushEventKind::ImportProgress {
                job_id: job_id.clone(),
                room_id: room_id.clone(),
                phase: ImportPhase::SendingEvents,
                sent: base_sent + sent,
                total: total_events,
                failed,
                message: None,
            });
        }

        // Explicitly drop any remaining buffers immediately
        buffers.clear();

        Ok(ResponseData::ImportBatchResult {
            sent,
            failed,
            errors,
        })
    }

    async fn send_single_imported_event(
        &self,
        client: &Client,
        room: &Room,
        source: ImportSource,
        ev: &ImportedEventDto,
        buffers: &mut [Vec<u8>],
    ) -> Result<(), WorkerError> {
        let meta_json = |raw_body: &str| {
            serde_json::json!({
                "original_sender": ev.original_sender,
                "original_ts": ev.original_ts_ms,
                "source": source,
                "read_only": true,
                "raw_body": raw_body,
            })
        };

        let payload = match &ev.kind {
            ImportedEventKindDto::Text { body } => {
                let compat_body = format!("[{}] {}: {}", source.label(), ev.original_sender, body);
                serde_json::json!({
                    "msgtype": "m.text",
                    "body": compat_body,
                    IMPORT_META_FIELD: meta_json(body),
                })
            }
            ImportedEventKindDto::System { body } => {
                let compat_body = format!("[{} · Sistem] {}", source.label(), body);
                serde_json::json!({
                    "msgtype": "m.notice",
                    "body": compat_body,
                    IMPORT_META_FIELD: meta_json(body),
                })
            }
            ImportedEventKindDto::Media { caption } => {
                let Some(buf_idx) = ev.media_buffer_index else {
                    return Err(validation_err("Indeks buffer media impor kosong."));
                };
                let slot = buffers.get_mut(buf_idx).ok_or_else(|| {
                    validation_err("Buffer media tidak ditemukan dalam payload batch.")
                })?;
                let bytes = std::mem::take(slot);
                if bytes.len() as u64 > CHAT_MEDIA_MAX_BYTES {
                    return Err(WorkerError::new(
                        ErrorCode::MediaTooLarge,
                        "Ukuran media melebihi batas 10 MB.",
                        false,
                        None,
                    ));
                }

                let encrypted_file = upload_encrypted_attachment(client, bytes).await?;
                let file_val = serde_json::to_value(encrypted_file).map_err(|e| {
                    WorkerError::new(
                        ErrorCode::InternalError,
                        format!("Gagal serialize EncryptedFile: {e}"),
                        false,
                        None,
                    )
                })?;

                let file_name = ev
                    .file_name
                    .clone()
                    .unwrap_or_else(|| "lampiran".to_string());
                let mime_type = ev
                    .mime_type
                    .clone()
                    .unwrap_or_else(|| "application/octet-stream".to_string());
                let msgtype = if mime_type.starts_with("image/") {
                    "m.image"
                } else {
                    "m.file"
                };

                let compat_body = if caption.trim().is_empty() {
                    file_name.clone()
                } else {
                    format!("{caption} ({file_name})")
                };

                serde_json::json!({
                    "msgtype": msgtype,
                    "body": compat_body,
                    "filename": file_name,
                    "file": file_val,
                    "info": {
                        "mimetype": mime_type,
                        "size": ev.size_bytes.unwrap_or(0),
                    },
                    IMPORT_META_FIELD: meta_json(caption),
                })
            }
        };

        send_raw_message_json(room, "m.room.message", payload, &ev.txn_id).await?;
        Ok(())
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

async fn find_existing_dm(
    client: &Client,
    own_uid: &OwnedUserId,
    target: &OwnedUserId,
) -> Option<Room> {
    for room in client.rooms() {
        if room.state() != matrix_sdk::RoomState::Joined {
            continue;
        }
        if !room.is_direct().await.unwrap_or(false) {
            continue;
        }
        // Cek apakah member aktif hanya own_uid + target
        let Ok(members) = room.members(RoomMemberships::ACTIVE).await else {
            continue;
        };
        let mut ids: Vec<OwnedUserId> = members.into_iter().map(|m| m.user_id().to_owned()).collect();
        ids.sort_by_key(|u| u.to_string());
        ids.dedup();

        let mut expected = vec![own_uid.to_owned(), target.to_owned()];
        expected.sort_by_key(|u| u.to_string());
        expected.dedup();

        if ids == expected {
            return Some(room);
        }
    }
    None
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
        if let Some(imp) = read_imported_room_state(&room).await {
            if imp.read_only {
                return Err(validation_err(
                    "Room arsip impor bersifat hanya-baca (read-only).",
                ));
            }
        }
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

        messages.sort_by_key(|m| m.timestamp_ms);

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
        if let Some(imp) = read_imported_room_state(&room).await {
            if imp.read_only {
                return Err(validation_err(
                    "Room arsip impor bersifat hanya-baca (read-only); tidak dapat mengirim pesan baru.",
                ));
            }
        }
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

    // --- Tahap 5: Verifikasi Perangkat & Key Request ---

    async fn room_members(&self, room_id: &str) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let rid = RoomId::parse(room_id.trim()).map_err(|_| {
            validation_err(format!("Format Room ID tidak valid: {room_id}"))
        })?;
        let room = client.get_room(&rid).ok_or_else(|| {
            WorkerError::new(
                ErrorCode::NotFound,
                format!("Room {room_id} tidak ditemukan di state lokal."),
                false,
                None,
            )
        })?;

        let members = room
            .members(RoomMemberships::ACTIVE)
            .await
            .map_err(|e| map_sdk_error(&e))?;

        let own_device_id = client.device_id().map(|d| d.to_string());

        let mut result = Vec::with_capacity(members.len());
        for member in members {
            let user_id = member.user_id().to_string();
            let display_name = member.display_name().map(|d| d.to_string());

            let user_devices = client
                .encryption()
                .get_user_devices(member.user_id())
                .await
                .map_err(|e| map_sdk_error(&e))?;

            let mut devices = Vec::new();
            for device in user_devices.devices() {
                let device_id = device.device_id().to_string();
                let device_display_name = device.display_name().map(|d| d.to_string());
                let fingerprint = device
                    .ed25519_key()
                    .map(|k| format_fingerprint(&k.to_base64()));
                let trust_state = map_device_trust_state(device.is_verified(), device.local_trust_state());
                let is_current = own_device_id.as_deref() == Some(device_id.as_str());

                devices.push(DeviceInfoDto {
                    user_id: user_id.clone(),
                    device_id,
                    display_name: device_display_name,
                    ed25519_fingerprint: fingerprint,
                    trust_state,
                    is_current_device: is_current,
                });
            }

            result.push(MemberWithDevices {
                user_id,
                display_name,
                devices,
            });
        }

        Ok(ResponseData::RoomMembers(result))
    }

    async fn device_list(
        &self,
        user_ids: Vec<String>,
    ) -> Result<ResponseData, WorkerError> {
        let client = self.require_client();
        let client = client?;

        let own_device_id = client.device_id().map(|d| d.to_string());
        let mut result = Vec::with_capacity(user_ids.len());

        for raw_uid in user_ids {
            let uid = UserId::parse(raw_uid.trim()).map_err(|_| {
                validation_err(format!("Format User ID tidak valid: {raw_uid}"))
            })?;

            let user_devices = client
                .encryption()
                .get_user_devices(&uid)
                .await
                .map_err(|e| map_sdk_error(&e))?;

            for device in user_devices.devices() {
                let device_id = device.device_id().to_string();
                let device_display_name = device.display_name().map(|d| d.to_string());
                let fingerprint = device
                    .ed25519_key()
                    .map(|k| format_fingerprint(&k.to_base64()));
                let trust_state = map_device_trust_state(device.is_verified(), device.local_trust_state());
                let is_current = own_device_id.as_deref() == Some(device_id.as_str());

                result.push(DeviceInfoDto {
                    user_id: uid.to_string(),
                    device_id,
                    display_name: device_display_name,
                    ed25519_fingerprint: fingerprint,
                    trust_state,
                    is_current_device: is_current,
                });
            }
        }

        Ok(ResponseData::Devices(result))
    }

    async fn device_set_trust(
        &self,
        user_id: &str,
        device_id: &str,
        trust: DeviceTrustInput,
    ) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let uid = UserId::parse(user_id.trim()).map_err(|_| {
            validation_err(format!("Format User ID tidak valid: {user_id}"))
        })?;
        let did = OwnedDeviceId::from(device_id.trim().to_string());

        let target_trust = match trust {
            DeviceTrustInput::Verified => LocalTrust::Verified,
            DeviceTrustInput::Blacklisted => LocalTrust::BlackListed,
            DeviceTrustInput::Unset => LocalTrust::Unset,
        };

        let device = client
            .encryption()
            .get_device(&uid, &did)
            .await
            .map_err(|e| map_crypto_store_error(&e))?
            .ok_or_else(|| {
                WorkerError::new(
                    ErrorCode::NotFound,
                    format!("Perangkat {device_id} milik {user_id} tidak ditemukan."),
                    false,
                    None,
                )
            })?;

        device
            .set_local_trust(target_trust)
            .await
            .map_err(|e| map_crypto_store_error(&e))?;

        // Pancarkan perubahan trust agar UI refresh panel + RoomList (badge trust).
        let affected_room_ids: Vec<String> = client
            .rooms()
            .iter()
            .map(|r| r.room_id().to_string())
            .collect();
        (self.push)(PushEventKind::DeviceTrustChanged {
            user_id: user_id.to_string(),
            device_id: device_id.to_string(),
            trust: map_local_trust(target_trust),
            affected_room_ids,
        });

        // Refresh RoomList agar badge trust room ter-update.
        let rooms = build_room_summaries(&client).await?;
        (self.push)(PushEventKind::RoomsUpdated(rooms));

        Ok(ResponseData::Ack {})
    }

    async fn key_request(
        &self,
        room_id: &str,
        event_id: &str,
    ) -> Result<ResponseData, WorkerError> {
        let client = self.require_client()?;
        let room = get_joined_or_known_room(&client, room_id)?;

        // Key request bersifat lintas room — tidak diblokir oleh read-only.
        let (session_id, sender_key, _algorithm, sender_user_id) =
            self.extract_key_request_info(&room, event_id).await?;

        let own_device_id = client
            .device_id()
            .ok_or_else(|| validation_err("Tidak dapat mendapatkan device ID milik klien."))?;

        let requesting_device_id = OwnedDeviceId::from(own_device_id.to_string());
        let request_id = OwnedTransactionId::from(Uuid::new_v4().to_string());

        let requested_key_info = RequestedKeyInfo::new(
            EventEncryptionAlgorithm::MegolmV1AesSha2,
            room.room_id().to_owned(),
            sender_key,
            session_id,
        );

        let content = ToDeviceRoomKeyRequestEventContent::new(
            Action::Request,
            Some(requested_key_info),
            requesting_device_id.clone(),
            request_id.clone(),
        );

        let raw_content = Raw::new(&content).map_err(|e| {
            validation_err(format!("Gagal serialize key request content: {e}"))
        })?;

        let mut messages = BTreeMap::new();
        let sender_uid = UserId::parse(&sender_user_id).map_err(|_| {
            validation_err(format!("Format user ID pengirim tidak valid: {sender_user_id}"))
        })?;
        let mut device_map = BTreeMap::new();
        device_map.insert(DeviceIdOrAllDevices::AllDevices, raw_content.cast());
        messages.insert(sender_uid.to_owned(), device_map);

        let request = ToDeviceSendRequest::new_raw(
            ToDeviceEventType::RoomKeyRequest,
            request_id,
            messages,
        );

        client.send(request).await.map_err(|e| map_http_error(&e))?;

        Ok(ResponseData::Ack {})
    }

    /// Ekstrak (session_id, sender_key, algorithm, sender_user_id) dari event terenkripsi.
    /// Coba load_or_fetch_event() dulu, fallback parse raw JSON m.room.encrypted.
    async fn extract_key_request_info(
        &self,
        room: &Room,
        event_id: &str,
    ) -> Result<(String, String, String, String), WorkerError> {
        let eid = OwnedEventId::parse(event_id).map_err(|_| {
            validation_err(format!("Format Event ID tidak valid: {event_id}"))
        })?;

        // Primary: load_or_fetch_event() (store lokal + jaringan fallback)
        if let Ok(ev) = room.load_or_fetch_event(&eid, None).await {
            if let Some(info) = ev.encryption_info() {
                let session_id = info.session_id.clone().unwrap_or_default();
                if !session_id.is_empty() {
                    // Ambil sender_key dan sender_user_id dari raw JSON event
                    let raw_val = ev.raw().json().get();
                    let val: serde_json::Value =
                        serde_json::from_str(raw_val).unwrap_or_default();
                    let content = val
                        .get("content")
                        .and_then(|c| c.as_object())
                        .cloned()
                        .unwrap_or_default();
                    let sender_key = content
                        .get("sender_key")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let sender_user_id = val
                        .get("sender")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !sender_key.is_empty() && !sender_user_id.is_empty() {
                        return Ok((
                            session_id,
                            sender_key,
                            "m.megolm.v1.aes-sha2".to_string(),
                            sender_user_id,
                        ));
                    }
                }
            }
        }

        // Terakhir: parse raw JSON m.room.encrypted dari raw event
        let raw_json = ev_raw_json(room, event_id).await?;
        let val: serde_json::Value = serde_json::from_str(&raw_json).map_err(|e| {
            validation_err(format!("Gagal parse event JSON: {e}"))
        })?;
        let content = val.get("content").and_then(|c| c.as_object()).ok_or_else(|| {
            validation_err("Event tidak memiliki content.")
        })?;
        let session_id = content
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let sender_key = content
            .get("sender_key")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let sender_user_id = val
            .get("sender")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if session_id.is_empty() || sender_key.is_empty() {
            return Err(validation_err(format!(
                "Event {event_id} tidak memiliki encryption info yang cukup untuk key request."
            )));
        }

        Ok((
            session_id,
            sender_key,
            "m.megolm.v1.aes-sha2".to_string(),
            sender_user_id,
        ))
    }
}

/// Map matrix_sdk LocalTrust -> worker_protocol DeviceTrustState (untuk push event DeviceTrustChanged).
fn map_local_trust(trust: LocalTrust) -> DeviceTrustState {
    match trust {
        LocalTrust::Verified => DeviceTrustState::VerifiedLocal,
        LocalTrust::BlackListed => DeviceTrustState::Blacklisted,
        LocalTrust::Unset | LocalTrust::Ignored => DeviceTrustState::Unverified,
    }
}

/// Map (is_verified, local_trust) -> DeviceTrustState dengan prioritas:
/// BlackListed > VerifiedLocal > VerifiedCrossSigned > Unverified.
fn map_device_trust_state(is_verified: bool, local_trust: LocalTrust) -> DeviceTrustState {
    if local_trust == LocalTrust::BlackListed {
        return DeviceTrustState::Blacklisted;
    }
    if local_trust == LocalTrust::Verified {
        return DeviceTrustState::VerifiedLocal;
    }
    if is_verified {
        return DeviceTrustState::VerifiedCrossSigned;
    }
    DeviceTrustState::Unverified
}

/// Ambil raw JSON event dari room (fallback untuk key request).
async fn ev_raw_json(room: &Room, event_id: &str) -> Result<String, WorkerError> {
    let eid = OwnedEventId::parse(event_id).map_err(|_| {
        validation_err(format!("Format Event ID tidak valid: {event_id}"))
    })?;
    if let Ok(ev) = room.load_or_fetch_event(&eid, None).await {
        let raw_val = ev.raw().json().get().to_string();
        return Ok(raw_val);
    }
    Err(validation_err(format!(
        "Tidak dapat mengambil raw event {event_id}."
    )))
}

async fn ensure_room_encrypted(room: &Room) -> Result<(), WorkerError> {
    if matches!(room.encryption_state(), EncryptionState::Encrypted) {
        return Ok(());
    }
    let enc_content = RoomEncryptionEventContent::new(EventEncryptionAlgorithm::MegolmV1AesSha2);
    room.send_state_event(enc_content)
        .await
        .map_err(|e| map_sdk_error(&e))?;
    Ok(())
}

async fn send_raw_state_json(
    room: &Room,
    event_type: &str,
    state_key: &str,
    content: serde_json::Value,
) -> Result<(), WorkerError> {
    room.send_state_event_raw(event_type, state_key, content)
        .await
        .map_err(|e| map_sdk_error(&e))?;
    Ok(())
}

async fn send_raw_message_json(
    room: &Room,
    event_type: &str,
    content: serde_json::Value,
    txn_id: &str,
) -> Result<String, WorkerError> {
    let res = room
        .send_raw(event_type, content)
        .with_transaction_id(&OwnedTransactionId::from(txn_id.to_string()))
        .await
        .map_err(|e| map_sdk_error(&e))?;
    Ok(res.event_id.to_string())
}

async fn upload_encrypted_attachment(
    client: &Client,
    bytes: Vec<u8>,
) -> Result<EncryptedFile, WorkerError> {
    let mut reader: &[u8] = &bytes;
    client
        .upload_encrypted_file(&mime::APPLICATION_OCTET_STREAM, &mut reader)
        .await
        .map_err(|e| map_sdk_error(&e))
}

async fn read_imported_room_state(room: &Room) -> Option<ImportedRoomState> {
    let raw_state = room
        .get_state_event(StateEventType::from(IMPORTED_STATE_EVENT_TYPE), "")
        .await
        .ok()
        .flatten()?;

    let raw_json_str = match &raw_state {
        RawAnySyncOrStrippedState::Sync(r) => r.json().get(),
        RawAnySyncOrStrippedState::Stripped(r) => r.json().get(),
    };

    let val: serde_json::Value = serde_json::from_str(raw_json_str).ok()?;
    let content = val.get("content")?;
    if content.get("imported").and_then(|v| v.as_bool()) != Some(true) {
        return None;
    }
    let source = content
        .get("source")
        .and_then(|v| serde_json::from_value::<ImportSource>(v.clone()).ok());
    let read_only = content
        .get("read_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    Some(ImportedRoomState { source, read_only })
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
    let mut seen = std::collections::HashSet::new();

    for room in client.rooms() {
        let state = room.state();
        if matches!(
            state,
            matrix_sdk::RoomState::Joined | matrix_sdk::RoomState::Invited
        ) {
            seen.insert(room.room_id().to_string());
            summaries.push(summarize_room(&room).await);
        }
    }

    for room in client.invited_rooms() {
        if seen.insert(room.room_id().to_string()) {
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
            RoomTrustBadge::DeviceListPending
        } else {
            RoomTrustBadge::Unencrypted
        });

    let imported_state = read_imported_room_state(room).await;
    let is_imported = imported_state.is_some();
    let is_read_only = imported_state.as_ref().map_or(false, |s| s.read_only);
    let import_source = imported_state.and_then(|s| s.source);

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
        is_imported,
        is_read_only,
        import_source,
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
        let mut messages: Vec<TimelineMessageDto> = joined_room
            .timeline
            .events
            .iter()
            .filter_map(map_timeline_event)
            .collect();
        if !messages.is_empty() {
            messages.sort_by_key(|m| m.timestamp_ms);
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
    // 1. Always inspect raw JSON first so custom `com.matrix_archive.import_meta`
    // is never stripped by typed Ruma deserialization.
    let raw_val: Option<serde_json::Value> = serde_json::from_str(ev.raw().json().get()).ok();
    let import_meta: Option<ImportEventMetaPayload> = raw_val
        .as_ref()
        .and_then(|v| v.get("content"))
        .and_then(|c| c.get(IMPORT_META_FIELD))
        .and_then(|m| serde_json::from_value(m.clone()).ok());

    // 2. Parse standard Matrix event structure for msgtype / encryption state.
    let parsed = ev.raw().deserialize().ok()?;
    let event_id = parsed.event_id().to_string();
    let sender = parsed.sender().to_string();
    let server_ts_ms: i64 = parsed.origin_server_ts().0.into();
    let is_encrypted = ev.encryption_info().is_some();

    let (mut kind, decryption_error) = match parsed {
        AnySyncTimelineEvent::MessageLike(msg_ev) => match msg_ev {
            AnySyncMessageLikeEvent::RoomMessage(room_msg) => {
                if let Some(orig) = room_msg.as_original() {
                    let k = match &orig.content.msgtype {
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
                    (k, None)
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

    let (sender_display_name, timestamp_ms, is_imported, import_source) = match import_meta {
        Some(meta) => {
            if let Some(raw_body) = meta.raw_body {
                match &mut kind {
                    MessageContentKind::Text { body } => *body = raw_body,
                    MessageContentKind::System { body } => *body = raw_body,
                    MessageContentKind::Media { body, .. } => *body = raw_body,
                    MessageContentKind::UnableToDecrypt { .. } => {}
                }
            }
            (
                meta.original_sender,
                meta.original_ts.unwrap_or(server_ts_ms),
                true,
                meta.source,
            )
        }
        None => (None, server_ts_ms, false, None),
    };

    Some(TimelineMessageDto {
        event_id,
        sender,
        sender_display_name,
        timestamp_ms,
        kind,
        is_encrypted,
        decryption_error,
        is_imported,
        import_source,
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
