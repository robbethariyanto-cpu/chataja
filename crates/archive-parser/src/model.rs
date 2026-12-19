use serde::{Deserialize, Serialize};
use thiserror::Error;
use worker_protocol::ImportSource;

#[derive(Debug, Error)]
pub enum ArchiveParseError {
    #[error("Ukuran arsip ({size_bytes} byte) melebihi batas maksimal 100 MB.")]
    ArchiveTooLarge { size_bytes: u64 },

    #[error("Path di dalam arsip ZIP tidak aman (terdeteksi path traversal / karakter terlarang): {path}")]
    UnsafeZipPath { path: String },

    #[error("Jumlah entri dalam ZIP ({count}) melebihi batas aman maksimal ({max}).")]
    TooManyZipEntries { count: usize, max: usize },

    #[error("Total ukuran uncompressed ZIP ({total_bytes} byte) melebihi batas aman ({max_bytes} byte).")]
    ZipBombSuspected { total_bytes: u64, max_bytes: u64 },

    #[error("Entri ZIP '{path}' melebihi batas ukuran yang diizinkan ({max_bytes} byte).")]
    ZipEntryTooLarge { path: String, max_bytes: u64 },

    #[error("Gagal membaca arsip ZIP: {0}")]
    ZipFormat(String),

    #[error("Format file ekspor tidak dikenali atau tidak valid: {0}")]
    InvalidFormat(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedArchive {
    pub source: ImportSource,
    pub chats: Vec<ImportedChat>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedChat {
    pub title: String,
    pub events: Vec<ImportedEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedEvent {
    pub index: usize,
    pub original_sender: String,
    pub original_ts_ms: i64,
    pub kind: ImportedEventKind,
    pub media: Option<ImportedMediaRef>,
    pub source: ImportSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportedEventKind {
    Text { body: String },
    Media { caption: String },
    System { body: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedMediaRef {
    pub archive_path: String,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub zip_entry_index: Option<usize>,
}
