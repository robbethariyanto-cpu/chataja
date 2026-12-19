use std::collections::HashMap;

use leptos::prelude::*;
use worker_protocol::{
    DeviceInfoDto, DeviceTrustState, ImportPhase, ImportSource, MemberWithDevices,
    MessageContentKind, PresenceState, RoomSummary, SessionSummary, SyncConnectionState,
    SyncStatusDto, TimelineMessageDto, WorkerError,
};

use crate::config::AppConfig;
use crate::tab_leader::{TabLeaderController, TabRole};
use crate::worker_client::WorkerClient;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptimisticStatus {
    Sending,
    Failed { error: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRequestStatus {
    Pending,
    Success,
    Failed { error: String },
}

#[derive(Debug, Clone)]
pub struct OptimisticMessage {
    pub txn_id: String,
    pub room_id: String,
    pub sender: String,
    pub body: String,
    pub timestamp_ms: i64,
    pub status: OptimisticStatus,
}

#[derive(Debug, Clone)]
pub struct PresenceInfo {
    pub presence: PresenceState,
    pub currently_active: Option<bool>,
    pub last_active_ago_ms: Option<u64>,
    pub status_msg: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ImportProgressUi {
    pub job_id: String,
    pub room_id: String,
    pub phase: ImportPhase,
    pub sent: u32,
    pub total: u32,
    pub failed: u32,
    pub message: Option<String>,
}

#[derive(Clone)]
pub struct AppState {
    pub config: AppConfig,
    pub worker: WorkerClient,
    pub tab_leader: RwSignal<Option<TabLeaderController>>,
    pub tab_role: RwSignal<TabRole>,

    pub initializing: RwSignal<bool>,
    pub session: RwSignal<Option<SessionSummary>>,
    pub session_expired_error: RwSignal<Option<WorkerError>>,
    pub sync_status: RwSignal<SyncStatusDto>,
    pub global_error: RwSignal<Option<String>>,

    pub rooms: RwSignal<Vec<RoomSummary>>,
    pub selected_room_id: RwSignal<Option<String>>,

    pub timeline_by_room: RwSignal<HashMap<String, Vec<TimelineMessageDto>>>,
    pub prev_batch_by_room: RwSignal<HashMap<String, Option<String>>>,
    pub optimistic_by_room: RwSignal<HashMap<String, Vec<OptimisticMessage>>>,
    pub typing_by_room: RwSignal<HashMap<String, Vec<String>>>,
    pub presence_by_user: RwSignal<HashMap<String, PresenceInfo>>,

    // Phase 1C Archive Importer UI state
    pub import_modal_open: RwSignal<bool>,
    pub import_progress: RwSignal<Option<ImportProgressUi>>,

    // Tahap 5: Device Verification panel UI state
    pub device_panel_open: RwSignal<bool>,
    pub device_panel_room_id: RwSignal<Option<String>>,
    pub device_members: RwSignal<Vec<MemberWithDevices>>,
    pub key_request_status: RwSignal<Option<KeyRequestStatus>>,
    pub key_request_error: RwSignal<Option<String>>,
}

impl AppState {
    pub fn new(config: AppConfig, worker: WorkerClient) -> Self {
        Self {
            config,
            worker,
            tab_leader: RwSignal::new(None),
            tab_role: RwSignal::new(TabRole::Checking),
            initializing: RwSignal::new(true),
            session: RwSignal::new(None),
            session_expired_error: RwSignal::new(None),
            sync_status: RwSignal::new(SyncStatusDto {
                state: SyncConnectionState::Idle,
                retry_in_ms: None,
                message: None,
            }),
            global_error: RwSignal::new(None),
            rooms: RwSignal::new(Vec::new()),
            selected_room_id: RwSignal::new(None),
            timeline_by_room: RwSignal::new(HashMap::new()),
            prev_batch_by_room: RwSignal::new(HashMap::new()),
            optimistic_by_room: RwSignal::new(HashMap::new()),
            typing_by_room: RwSignal::new(HashMap::new()),
            presence_by_user: RwSignal::new(HashMap::new()),
            import_modal_open: RwSignal::new(false),
            import_progress: RwSignal::new(None),
            device_panel_open: RwSignal::new(false),
            device_panel_room_id: RwSignal::new(None),
            device_members: RwSignal::new(Vec::new()),
            key_request_status: RwSignal::new(None),
            key_request_error: RwSignal::new(None),
        }
    }

    pub fn clear_session_data(&self) {
        self.session.set(None);
        self.session_expired_error.set(None);
        self.rooms.set(Vec::new());
        self.selected_room_id.set(None);
        self.timeline_by_room.set(HashMap::new());
        self.prev_batch_by_room.set(HashMap::new());
        self.optimistic_by_room.set(HashMap::new());
        self.typing_by_room.set(HashMap::new());
        self.presence_by_user.set(HashMap::new());
        self.import_modal_open.set(false);
        self.import_progress.set(None);
        self.device_panel_open.set(false);
        self.device_panel_room_id.set(None);
        self.device_members.set(Vec::new());
        self.key_request_status.set(None);
        self.key_request_error.set(None);
        self.sync_status.set(SyncStatusDto {
            state: SyncConnectionState::Idle,
            retry_in_ms: None,
            message: None,
        });
    }

    pub fn append_timeline_messages(&self, room_id: &str, incoming: Vec<TimelineMessageDto>) {
        if incoming.is_empty() {
            return;
        }
        let own_user = self.session.get_untracked().map(|s| s.user_id);

        self.optimistic_by_room.update(|map| {
            if let Some(opt_list) = map.get_mut(room_id) {
                opt_list.retain(|opt| {
                    !incoming.iter().any(|msg| {
                        let same_sender = own_user
                            .as_deref()
                            .map(|u| u == msg.sender)
                            .unwrap_or(false);
                        let same_body = match &msg.kind {
                            MessageContentKind::Text { body } => body == &opt.body,
                            _ => false,
                        };
                        same_sender && same_body
                    })
                });
            }
        });

        self.timeline_by_room.update(|map| {
            let list = map.entry(room_id.to_string()).or_default();
            for msg in incoming {
                if !list.iter().any(|existing| existing.event_id == msg.event_id) {
                    list.push(msg);
                }
            }
            list.sort_by_key(|m| m.timestamp_ms);
        });
    }

    pub fn prepend_backfill_messages(
        &self,
        room_id: &str,
        older: Vec<TimelineMessageDto>,
        prev_batch: Option<String>,
    ) {
        self.prev_batch_by_room.update(|map| {
            map.insert(room_id.to_string(), prev_batch);
        });

        self.timeline_by_room.update(|map| {
            let list = map.entry(room_id.to_string()).or_default();
            for msg in older {
                if !list.iter().any(|existing| existing.event_id == msg.event_id) {
                    list.push(msg);
                }
            }
            list.sort_by_key(|m| m.timestamp_ms);
        });
    }

    pub fn replace_room_timeline(
        &self,
        room_id: &str,
        messages: Vec<TimelineMessageDto>,
        prev_batch: Option<String>,
    ) {
        self.prev_batch_by_room.update(|map| {
            map.insert(room_id.to_string(), prev_batch);
        });
        self.timeline_by_room.update(|map| {
            let mut sorted = messages;
            sorted.sort_by_key(|m| m.timestamp_ms);
            map.insert(room_id.to_string(), sorted);
        });
    }

    /// Handler push DeviceTrustChanged dari worker: refresh device panel (jika terbuka)
    /// dan RoomList (badge trust) dipush lewat RoomsUpdated dari engine.
    pub fn handle_device_trust_changed(
        &self,
        _user_id: &str,
        _device_id: &str,
        _trust: DeviceTrustState,
        _affected_room_ids: Vec<String>,
    ) {
        // Jika panel perangkat terbuka untuk room yang terkait, trigger refresh
        // lewat RoomMembers yang akan dipanggil ulang oleh chat_view setelah
        // menerima push ini. Di sini kami tandai agar panel tahu ada perubahan.
        let panel_room = self.device_panel_room_id.get_untracked();
        if self.device_panel_open.get() && panel_room.is_some() {
            // Panel akan di-refresh ulang oleh chat_view melalui re-request RoomMembers
            // saat DeviceTrustChanged diterima. Kami tidak perlu set apa-apa di sini;
            // RoomList sudah di-refresh oleh PushEventKind::RoomsUpdated dari engine.
        }
    }

    /// Buka panel verifikasi perangkat untuk room tertentu.
    pub fn open_device_panel(&self, room_id: String) {
        self.device_panel_room_id.set(Some(room_id));
        self.device_panel_open.set(true);
        self.key_request_status.set(None);
        self.key_request_error.set(None);
    }

    pub fn close_device_panel(&self) {
        self.device_panel_open.set(false);
        self.device_panel_room_id.set(None);
        self.device_members.set(Vec::new());
    }

    pub fn set_device_members(&self, members: Vec<MemberWithDevices>) {
        self.device_members.set(members);
    }

    pub fn set_key_request_status(&self, status: KeyRequestStatus) {
        self.key_request_status.set(Some(status));
        match &status {
            KeyRequestStatus::Failed { error } => {
                self.key_request_error.set(Some(error.clone()));
            }
            _ => {
                self.key_request_error.set(None);
            }
        }
    }
}

pub fn format_time_hhmm(timestamp_ms: i64) -> String {
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(timestamp_ms as f64));
    let hours = date.get_hours();
    let minutes = date.get_minutes();
    format!("{hours:02}:{minutes:02}")
}

pub fn format_datetime_dmy_hm(timestamp_ms: i64) -> String {
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(timestamp_ms as f64));
    let day = date.get_date();
    let month = date.get_month() + 1;
    let year = date.get_full_year();
    let hours = date.get_hours();
    let minutes = date.get_minutes();
    format!("{day:02}/{month:02}/{year} {hours:02}:{minutes:02}")
}

pub fn import_source_label(source: Option<ImportSource>) -> &'static str {
    match source {
        Some(ImportSource::WhatsApp) => "WhatsApp",
        Some(ImportSource::Telegram) => "Telegram",
        None => "Arsip",
    }
}
