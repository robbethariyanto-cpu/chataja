use matrix_sdk::encryption::LocalTrust;
use matrix_sdk::{EncryptionState, Room, RoomMemberships};
use worker_protocol::{RoomTrustBadge, WorkerError};

use crate::error::map_sdk_error;

/// Computes the aggregate E2EE verification badge for a room by iterating
/// active room members and inspecting each member's known devices (`LocalTrust` / `is_verified`).
///
/// Precedence:
/// 1) `HasBlacklistedDevices` if any known device is `LocalTrust::BlackListed`.
/// 2) `HasUnverifiedDevices` if any known device is neither cross-signed nor locally verified.
/// 3) `DeviceListPending` if any active member has an empty cached device list (not yet synced).
/// 4) `AllVerified` if every active member has >=1 device and all are trusted.
pub async fn compute_room_trust_badge(room: &Room) -> Result<RoomTrustBadge, WorkerError> {
    if !matches!(room.encryption_state(), EncryptionState::Encrypted) {
        return Ok(RoomTrustBadge::Unencrypted);
    }

    let client = room.client();
    let encryption = client.encryption();
    let members = room
        .members(RoomMemberships::ACTIVE)
        .await
        .map_err(|e| map_sdk_error(&e))?;

    if members.is_empty() {
        return Ok(RoomTrustBadge::DeviceListPending);
    }

    let mut has_unverified = false;
    let mut has_pending = false;

    for member in members {
        let user_devices = encryption
            .get_user_devices(member.user_id())
            .await
            .map_err(|e| map_sdk_error(&e))?;

        let mut device_count = 0usize;
        for device in user_devices.devices() {
            device_count += 1;
            if device.local_trust_state() == LocalTrust::BlackListed {
                return Ok(RoomTrustBadge::HasBlacklistedDevices);
            }
            let is_trusted =
                device.is_verified() || device.local_trust_state() == LocalTrust::Verified;
            if !is_trusted {
                has_unverified = true;
            }
        }

        if device_count == 0 {
            has_pending = true;
        }
    }

    if has_unverified {
        Ok(RoomTrustBadge::HasUnverifiedDevices)
    } else if has_pending {
        Ok(RoomTrustBadge::DeviceListPending)
    } else {
        Ok(RoomTrustBadge::AllVerified)
    }
}
