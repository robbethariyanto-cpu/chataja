use leptos::prelude::*;
use worker_protocol::{
    DeviceInfoDto, DeviceTrustInput, DeviceTrustState, MemberWithDevices, RequestKind,
    ResponseData,
};

use crate::state::{AppState, KeyRequestStatus};

#[component]
pub fn DevicePanel(state: AppState) -> impl IntoView {
    let panel_open = state.device_panel_open;
    let panel_room_id = state.device_panel_room_id;
    let device_members = state.device_members;
    let key_request_status = state.key_request_status;
    let key_request_error = state.key_request_error;

    let own_user_id = move || {
        state
            .session
            .get()
            .map(|s| s.user_id.clone())
            .unwrap_or_default()
    };

    let refresh_members = {
        let state = state.clone();
        move |room_id: String| {
            let st = state.clone();
            let rid = room_id.clone();
            leptos::task::spawn_local(async move {
                match st.worker.request(RequestKind::RoomMembers { room_id: rid }).await {
                    Ok(ResponseData::RoomMembers(members)) => {
                        st.set_device_members(members);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        st.global_error.set(Some(err.message));
                    }
                }
            });
        }
    };

    // Buka panel + muat member saat room_id berubah
    Effect::new(move |_| {
        if let Some(room_id) = panel_room_id.get() {
            if panel_open.get() {
                refresh_members(room_id);
            }
        }
    });

    let set_trust = {
        let state = state.clone();
        move |user_id: String, device_id: String, trust: DeviceTrustInput| {
            let st = state.clone();
            let uid = user_id.clone();
            let did = device_id.clone();
            leptos::task::spawn_local(async move {
                match st
                    .worker
                    .request(RequestKind::DeviceSetTrust {
                        user_id: uid,
                        device_id: did,
                        trust,
                    })
                    .await
                {
                    Ok(ResponseData::Ack {}) => {
                        // Refresh panel + RoomList via push DeviceTrustChanged + RoomsUpdated
                        if let Some(room_id) = state.device_panel_room_id.get() {
                            refresh_members(room_id);
                        }
                    }
                    Err(err) => {
                        state.global_error.set(Some(err.message));
                    }
                }
            });
        }
    };

    let request_key = {
        let state = state.clone();
        move |room_id: String, event_id: String| {
            let st = state.clone();
            st.set_key_request_status(KeyRequestStatus::Pending);
            leptos::task::spawn_local(async move {
                match st
                    .worker
                    .request(RequestKind::KeyRequest {
                        room_id: room_id.clone(),
                        event_id: event_id.clone(),
                    })
                    .await
                {
                    Ok(ResponseData::Ack {}) => {
                        st.set_key_request_status(KeyRequestStatus::Success);
                        // Minta RoomSelect ulang agar event yang tidak bisa didekripsi
                        // dicoba kembali di sync berikutnya. RoomSelect ditangani di chat_view.
                        // Di sini kami hanya tandai sukses; chat_view akan panggil RoomSelect.
                    }
                    Err(err) => {
                        st.set_key_request_status(KeyRequestStatus::Failed {
                            error: err.message,
                        });
                    }
                }
            });
        }
    };

    let trust_label = |trust: DeviceTrustState| -> &'static str {
        match trust {
            DeviceTrustState::VerifiedCrossSigned => "Terverifikasi (Cross-Signing)",
            DeviceTrustState::VerifiedLocal => "Terverifikasi (Lokal)",
            DeviceTrustState::Unverified => "Belum Terverifikasi",
            DeviceTrustState::Blacklisted => "Dihitamkan",
        }
    };

    let trust_class = |trust: DeviceTrustState| -> &'static str {
        match trust {
            DeviceTrustState::VerifiedCrossSigned | DeviceTrustState::VerifiedLocal => {
                "device-trust-verified"
            }
            DeviceTrustState::Unverified => "device-trust-unverified",
            DeviceTrustState::Blacklisted => "device-trust-blacklisted",
        }
    };

    view! {
        <div
            class=move || {
                if panel_open.get() {
                    "device-panel device-panel-open"
                } else {
                    "device-panel"
                }
            }
        >
            <div class="device-panel-backdrop"
                on:click=move |_| state.close_device_panel()
            />
            <div class="device-panel-content">
                <div class="device-panel-header">
                    <h3>"Perangkat & Verifikasi"</h3>
                    <button
                        class="btn-secondary btn-sm"
                        on:click=move |_| state.close_device_panel()
                    >
                        "Tutup"
                    </button>
                </div>

                <div class="device-panel-note">
                    <p>
                        "Verifikasi manual: bandingkan fingerprint perangkat dengan yang ditampilkan "
                        "pada perangkat tujuan (di luar aplikasi). Chataja belum mendukung cross-signing otomatis."
                    </p>
                </div>

                <div class="device-panel-list">
                    {move || {
                        let room_label = panel_room_id.get()
                            .map(|rid| format!("Room: {}", rid))
                            .unwrap_or_else(|| "Pilih room".to_string());
                        view! {
                            <div class="device-panel-room-label">{room_label}</div>
                            <For
                                each=move || device_members.get()
                                key=|member| member.user_id.clone()
                                children=move |member| {
                                    let member_user_id = member.user_id.clone();
                                    let member_display = member.display_name.clone().unwrap_or_else(|| member.user_id.clone());
                                    let is_own = own_user_id() == member.user_id;

                                    view! {
                                        <div class="device-panel-member">
                                            <div class="device-panel-member-header">
                                                <span class="device-panel-member-name">{member_display}</span>
                                                <span class="device-panel-member-id">{member.user_id}</span>
                                                {is_own.then(|| view! {
                                                    <span class="device-panel-own-tag">"(Anda)"</span>
                                                })}
                                            </div>
                                            <ul class="device-panel-device-list">
                                                {move || {
                                                    let own_device_id = state.session.get()
                                                        .map(|s| s.device_id.clone())
                                                        .unwrap_or_default();
                                                    member.devices.iter().map(|dev| {
                                                        let is_current = dev.device_id == own_device_id;
                                                        view! {
                                                            <li class="device-panel-device-item">
                                                                <div class="device-panel-device-info">
                                                                    <span class="device-panel-device-id">{dev.device_id.clone()}</span>
                                                                    {dev.display_name.as_ref().map(|dn| view! {
                                                                        <span class="device-panel-device-display-name">({dn})</span>
                                                                    })}
                                                                    {is_current.then(|| view! {
                                                                        <span class="device-panel-current-tag">"Perangkat Ini"</span>
                                                                    })}
                                                                </div>
                                                                <div class="device-panel-device-trust">
                                                                    <span class=format!("device-trust-badge {}", trust_class(dev.trust_state))>
                                                                        {trust_label(dev.trust_state)}
                                                                    </span>
                                                                </div>
                                                                <div class="device-panel-device-fingerprint">
                                                                    {dev.ed25519_fingerprint.as_ref().map(|fp| view! {
                                                                        <span class="device-panel-fingerprint">{fp}</span>
                                                                    }).unwrap_or_else(|| view! {
                                                                        <span class="device-panel-fingerprint">"-"</span>
                                                                    })}
                                                                </div>
                                                                <div class="device-panel-device-actions">
                                                                    <button
                                                                        class="btn-secondary btn-sm device-action-verify"
                                                                        on:click=move |_| {
                                                                            set_trust(member_user_id.clone(), dev.device_id.clone(), DeviceTrustInput::Verified);
                                                                        }
                                                                    >
                                                                        "Verifikasi Manual"
                                                                    </button>
                                                                    <button
                                                                        class="btn-secondary btn-sm device-action-blacklist"
                                                                        on:click=move |_| {
                                                                            set_trust(member_user_id.clone(), dev.device_id.clone(), DeviceTrustInput::Blacklisted);
                                                                        }
                                                                    >
                                                                        "Blacklist"
                                                                    </button>
                                                                    <button
                                                                        class="btn-secondary btn-sm device-action-reset"
                                                                        on:click=move |_| {
                                                                            set_trust(member_user_id.clone(), dev.device_id.clone(), DeviceTrustInput::Unset);
                                                                        }
                                                                    >
                                                                        "Reset (Unset)"
                                                                    </button>
                                                                </div>
                                                            </li>
                                                        }
                                                    }).collect::<Vec<_>>()
                                                }}
                                            </ul>
                                            {member.devices.is_empty().then(|| view! {
                                                <div class="device-panel-device-empty">
                                                    "Belum ada perangkat yang tersedia (DeviceListPending)."
                                                </div>
                                            })}
                                        </div>
                                    }
                                }
                            />
                        }
                    }}
                </div>

                {move || key_request_status.get().map(|status| {
                    let msg = match status {
                        KeyRequestStatus::Success => "Permintaan kunci terkirim. Silakan tunggu sinkronisasi berikutnya untuk dekripsi ulang.".to_string(),
                        KeyRequestStatus::Failed { error } => format!("Gagal meminta kunci: {error}"),
                        KeyRequestStatus::Pending => "Mengirim permintaan kunci...".to_string(),
                    };
                    let cls = match status {
                        KeyRequestStatus::Success => "key-request-ok",
                        KeyRequestStatus::Failed { .. } => "key-request-error",
                        KeyRequestStatus::Pending => "key-request-pending",
                    };
                    view! {
                        <div class=format!("key-request-status {cls}")>{msg}</div>
                    }
                })}
            </div>
        </div>
    }
}
