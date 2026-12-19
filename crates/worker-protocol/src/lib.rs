use serde::{Deserialize, Serialize};

/// Maximum runtime media attachment size for Phase 1B chat uploads (10 MB)
/// to avoid browser OOM (plaintext + ciphertext + Blob ≈ 2-3x memory).
pub const CHAT_MEDIA_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// Maximum archive import size for Phase 1C (100 MB).
pub const IMPORT_ARCHIVE_MAX_BYTES: u64 = 100 * 1024 * 1024;

/// Wire envelope sent from UI main thread to Crypto/Matrix Worker.
///
/// Transported via `postMessage({ json: serde_json::to_string(&req), buffers?: ArrayBuffer[] }, transfer)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerRequest {
    pub id: String,
    #[serde(flatten)]
    pub kind: RequestKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RequestKind {
    AuthRestoreSession {},
    AuthLogin {
        homeserver_url: String,
        username: String,
        password: String,
        device_display_name: String,
    },
    AuthLogout {},
    SyncStart {},
    SyncStop {},

    RoomList {},
    RoomCreate {
        name: String,
        topic: Option<String>,
        invite_user_ids: Vec<String>,
        is_direct: bool,
    },
    RoomJoin {
        room_id: String,
    },
    RoomLeave {
        room_id: String,
    },
    RoomInvite {
        room_id: String,
        user_id: String,
    },
    RoomMembers {
        room_id: String,
    },
    RoomSelect {
        room_id: String,
        limit: u32,
    },
    RoomBackfill {
        room_id: String,
        from_token: Option<String>,
        limit: u32,
    },
    RoomSendText {
        room_id: String,
        body: String,
        txn_id: String,
    },
    /// Plaintext media bytes arrive alongside this request as a transferred `ArrayBuffer`.
    RoomSendMedia {
        room_id: String,
        file_name: String,
        mime_type: String,
        size_bytes: u64,
        txn_id: String,
    },
    MediaUploadCancel {
        txn_id: String,
    },
    MediaDecrypt {
        room_id: String,
        event_id: String,
    },
    RoomSetTyping {
        room_id: String,
        typing: bool,
    },

    UserProfile {
        user_id: String,
    },
    DeviceList {
        user_ids: Vec<String>,
    },
    DeviceSetTrust {
        user_id: String,
        device_id: String,
        trust: DeviceTrustInput,
    },
    KeyRequest {
        room_id: String,
        event_id: String,
    },

    // --- Phase 1C: Archive Importer ---
    ImportCreateRoom {
        chat_name: String,
        source: ImportSource,
        topic: Option<String>,
    },
    ImportSendBatch {
        job_id: String,
        room_id: String,
        source: ImportSource,
        total_events: u32,
        base_sent: u32,
        events: Vec<ImportedEventDto>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportSource {
    WhatsApp,
    Telegram,
}

impl ImportSource {
    pub fn label(self) -> &'static str {
        match self {
            ImportSource::WhatsApp => "WhatsApp",
            ImportSource::Telegram => "Telegram",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportPhase {
    Parsing,
    CreatingRoom,
    UploadingMedia,
    SendingEvents,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedEventDto {
    pub txn_id: String,
    pub original_sender: String,
    pub original_ts_ms: i64,
    pub kind: ImportedEventKindDto,
    pub media_buffer_index: Option<usize>,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImportedEventKindDto {
    Text { body: String },
    Media { caption: String },
    System { body: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceTrustInput {
    Verified,
    Blacklisted,
    Unset,
}

/// Wire envelope returned from Worker to UI in response to a specific `WorkerRequest.id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerResponse {
    Ok {
        id: String,
        ok: bool, // always true
        data: ResponseData,
    },
    Err {
        id: String,
        ok: bool, // always false
        error: WorkerError,
    },
}

impl WorkerResponse {
    pub fn success(id: impl Into<String>, data: ResponseData) -> Self {
        Self::Ok {
            id: id.into(),
            ok: true,
            data,
        }
    }

    pub fn failure(id: impl Into<String>, error: WorkerError) -> Self {
        Self::Err {
            id: id.into(),
            ok: false,
            error,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ResponseData {
    Session(Option<SessionSummary>),
    Ack {},
    Rooms(Vec<RoomSummary>),
    RoomCreated(RoomSummary),
    RoomTimeline(TimelinePage),
    RoomMembers(Vec<MemberWithDevices>),
    MessageSent {
        event_id: String,
    },
    MediaDecrypted {
        mime_type: String,
        file_name: String,
        byte_length: u64,
    },
    UserProfile(UserProfileDto),
    Devices(Vec<DeviceInfoDto>),
    ImportBatchResult {
        sent: u32,
        failed: u32,
        errors: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

impl WorkerError {
    pub fn new(
        code: ErrorCode,
        message: impl Into<String>,
        retryable: bool,
        retry_after_ms: Option<u64>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            retryable,
            retry_after_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    NetworkUnreachable,
    RateLimited,
    Unauthorized,
    BadCredentials,
    HomeserverMismatch,
    DecryptKeyMissing,
    DecryptHashMismatch,
    MediaTooLarge,
    UploadCancelled,
    CryptoStoreError,
    ValidationError,
    NotFound,
    NotImplemented,
    InternalError,
}

/// Unsolicited push notifications from Worker to UI (`id: null`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerPushEvent {
    pub id: Option<()>,
    #[serde(flatten)]
    pub event: PushEventKind,
}

impl WorkerPushEvent {
    pub fn new(event: PushEventKind) -> Self {
        Self { id: None, event }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", content = "payload", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PushEventKind {
    SyncStatus(SyncStatusDto),
    RoomsUpdated(Vec<RoomSummary>),
    TimelineAppend {
        room_id: String,
        messages: Vec<TimelineMessageDto>,
    },
    TypingUpdate {
        room_id: String,
        user_ids: Vec<String>,
    },
    PresenceUpdate {
        user_id: String,
        presence: PresenceState,
        currently_active: Option<bool>,
        last_active_ago_ms: Option<u64>,
        status_msg: Option<String>,
    },
    UploadProgress {
        txn_id: String,
        phase: TransferPhase,
        loaded: u64,
        total: u64,
    },
    DecryptProgress {
        event_id: String,
        phase: TransferPhase,
        loaded: u64,
        total: u64,
    },
    DeviceTrustChanged {
        user_id: String,
        device_id: String,
        trust: DeviceTrustState,
        affected_room_ids: Vec<String>,
    },
    ImportProgress {
        job_id: String,
        room_id: String,
        phase: ImportPhase,
        sent: u32,
        total: u32,
        failed: u32,
        message: Option<String>,
    },
    SessionExpired {
        error: WorkerError,
    },
}

// --- Separate lightweight protocol for `import-worker` (no matrix-sdk) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportWorkerRequest {
    pub id: String,
    #[serde(flatten)]
    pub kind: ImportWorkerRequestKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ImportWorkerRequestKind {
    /// Buffers arrive via postMessage transfer:
    /// chat_buffer (when has_primary_buffer=true) and zip_buffer (when has_zip_buffer=true).
    BeginParse {
        job_id: String,
        source: ImportSource,
        primary_file_name: Option<String>,
        has_primary_buffer: bool,
        has_zip_buffer: bool,
    },
    ReadBatch {
        job_id: String,
        chat_index: usize,
        offset: usize,
        limit: usize,
    },
    CloseJob {
        job_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ImportWorkerResponse {
    Ok {
        id: String,
        ok: bool,
        data: ImportWorkerData,
    },
    Err {
        id: String,
        ok: bool,
        error: WorkerError,
    },
}

impl ImportWorkerResponse {
    pub fn success(id: impl Into<String>, data: ImportWorkerData) -> Self {
        Self::Ok {
            id: id.into(),
            ok: true,
            data,
        }
    }

    pub fn failure(id: impl Into<String>, error: WorkerError) -> Self {
        Self::Err {
            id: id.into(),
            ok: false,
            error,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedChatSummary {
    pub chat_index: usize,
    pub title: String,
    pub total_events: usize,
    pub media_events: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ImportWorkerData {
    ArchiveReady {
        job_id: String,
        source: ImportSource,
        chats: Vec<ParsedChatSummary>,
        warnings: Vec<String>,
    },
    Batch {
        events: Vec<ImportedEventDto>,
        next_offset: usize,
        has_more: bool,
        warnings: Vec<String>,
    },
    Ack {},
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferPhase {
    Encrypting,
    Uploading,
    Downloading,
    Decrypting,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub homeserver_url: String,
    pub user_id: String,
    pub device_id: String,
    pub ed25519_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RoomTrustBadge {
    /// Room is not encrypted (m.room.encryption absent).
    Unencrypted,
    /// Room is encrypted and every active member has >=1 device and all known devices are verified.
    AllVerified,
    /// Room is encrypted, but at least one member has an unverified device (yellow warning).
    HasUnverifiedDevices,
    /// Room is encrypted, and at least one member device is explicitly blacklisted (red/amber warning).
    HasBlacklistedDevices,
    /// Room is encrypted, but at least one member's device list has not synced yet (grey pending badge).
    DeviceListPending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomMembershipKind {
    Joined,
    Invited,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomSummary {
    pub room_id: String,
    pub name: String,
    pub topic: Option<String>,
    pub membership: RoomMembershipKind,
    pub is_encrypted: bool,
    pub is_direct: bool,
    pub is_imported: bool,
    #[serde(default)]
    pub is_read_only: bool,
    #[serde(default)]
    pub import_source: Option<ImportSource>,
    pub trust_badge: RoomTrustBadge,
    pub unread_count: u64,
    pub last_message_preview: Option<String>,
    pub last_message_ts: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelinePage {
    pub room_id: String,
    pub messages: Vec<TimelineMessageDto>,
    pub prev_batch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineMessageDto {
    pub event_id: String,
    pub sender: String,
    pub sender_display_name: Option<String>,
    /// Server origin_server_ts or imported original_ts (UTC ms)
    pub timestamp_ms: i64,
    pub kind: MessageContentKind,
    pub is_encrypted: bool,
    pub decryption_error: Option<String>,
    pub is_imported: bool,
    #[serde(default)]
    pub import_source: Option<ImportSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "msgtype", rename_all = "snake_case")]
pub enum MessageContentKind {
    Text {
        body: String,
    },
    Media {
        body: String,
        file_name: String,
        mime_type: String,
        size_bytes: Option<u64>,
        is_image: bool,
        is_encrypted_file: bool,
    },
    UnableToDecrypt {
        reason: String,
    },
    System {
        body: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberWithDevices {
    pub user_id: String,
    pub display_name: Option<String>,
    pub devices: Vec<DeviceInfoDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfoDto {
    pub user_id: String,
    pub device_id: String,
    pub display_name: Option<String>,
    pub ed25519_fingerprint: Option<String>,
    pub trust_state: DeviceTrustState,
    pub is_current_device: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceTrustState {
    VerifiedLocal,
    VerifiedCrossSigned,
    Unverified,
    Blacklisted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProfileDto {
    pub user_id: String,
    pub display_name: Option<String>,
    pub avatar_mxc: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceState {
    Online,
    Unavailable,
    Offline,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStatusDto {
    pub state: SyncConnectionState,
    pub retry_in_ms: Option<u64>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncConnectionState {
    Idle,
    Syncing,
    Connected,
    Reconnecting,
    Stopped,
}
