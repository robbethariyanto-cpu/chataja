pub mod banners;
pub mod chat_view;
pub mod device_panel;
pub mod import_modal;
pub mod login;
pub mod sidebar;

use worker_protocol::RoomTrustBadge;

pub fn trust_badge_info(badge: RoomTrustBadge) -> (&'static str, &'static str, &'static str) {
    match badge {
        RoomTrustBadge::AllVerified => (
            "trust-verified",
            "trust-tag-verified",
            "Semua perangkat terverifikasi",
        ),
        RoomTrustBadge::HasUnverifiedDevices => (
            "trust-unverified",
            "trust-tag-unverified",
            "Ada perangkat belum terverifikasi",
        ),
        RoomTrustBadge::HasBlacklistedDevices => (
            "trust-blacklisted",
            "trust-tag-blacklisted",
            "Ada perangkat diblokir",
        ),
        RoomTrustBadge::DeviceListPending => (
            "trust-pending",
            "trust-tag-pending",
            "Status perangkat belum tersedia",
        ),
        RoomTrustBadge::Unencrypted => (
            "trust-unencrypted",
            "",
            "Tidak terenkripsi",
        ),
    }
}
