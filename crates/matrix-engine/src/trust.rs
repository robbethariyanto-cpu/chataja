use matrix_sdk::encryption::LocalTrust;
use matrix_sdk::{EncryptionState, Room, RoomMemberships};
use worker_protocol::{RoomTrustBadge, WorkerError};

use crate::error::map_sdk_error;

/// Computes the aggregate E2EE verification badge for a room by iterating
/// active room members and inspecting each member's known devices (`LocalTrust` / `is_verified`).
///
/// Rules:
/// - If room is not encrypted (`m.room.encryption` absent) -> `RoomTrustBadge::Unencrypted`.
/// - If any known device of an active member is `LocalTrust::BlackListed` -> `RoomTrustBadge::HasBlacklistedDevices`.
/// - If any known device is neither locally trusted nor cross-signed (`!device.is_verified()`) -> `RoomTrustBadge::HasUnverifiedDevices`.
/// - Otherwise (all known devices of active members are verified) -> `RoomTrustBadge::AllVerified`.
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

    let mut has_unverified = false;

    for member in members {
        let user_devices = encryption
            .get_user_devices(member.user_id())
            .await
            .map_err(|e| map_sdk_error(&e))?;

        for device in user_devices.devices() {
            if device.local_trust_state() == LocalTrust::BlackListed {
                return Ok(RoomTrustBadge::HasBlacklistedDevices);
            }
            if !device.is_verified() {
                has_unverified = true;
            }
        }
    }

    if has_unverified {
        Ok(RoomTrustBadge::HasUnverifiedDevices)
    } else {
        Ok(RoomTrustBadge::AllVerified)
    }
}
