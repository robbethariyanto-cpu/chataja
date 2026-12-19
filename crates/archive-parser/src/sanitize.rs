use std::collections::HashMap;
use std::io::{Read, Seek};

use worker_protocol::IMPORT_ARCHIVE_MAX_BYTES;
use zip::ZipArchive;

use crate::model::ArchiveParseError;

/// Anti zip-bomb limits for browser WASM execution.
pub const MAX_ZIP_ENTRIES: usize = 5_000;
pub const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 180 * 1024 * 1024;
pub const MAX_PRIMARY_TEXT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ZipEntryMeta {
    pub index: usize,
    pub sanitized_path: String,
    pub file_name: String,
    pub size_bytes: u64,
}

#[derive(Debug, Default, Clone)]
pub struct ZipManifest {
    pub entries: Vec<ZipEntryMeta>,
    pub by_path_lower: HashMap<String, usize>,
    pub by_name_lower: HashMap<String, Vec<usize>>,
}

impl ZipManifest {
    pub fn find_by_ref(&self, raw_ref: &str) -> Option<&ZipEntryMeta> {
        let normalized = raw_ref
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_lowercase();
        if let Some(&idx) = self.by_path_lower.get(&normalized) {
            return self.entries.get(idx);
        }
        let suffix = format!("/{normalized}");
        if let Some(meta) = self
            .entries
            .iter()
            .find(|e| e.sanitized_path.to_lowercase().ends_with(&suffix))
        {
            return Some(meta);
        }
        let base = normalized.rsplit('/').next().unwrap_or(&normalized);
        if let Some(indices) = self.by_name_lower.get(base) {
            if let Some(&idx) = indices.first() {
                return self.entries.get(idx);
            }
        }
        None
    }

    pub fn find_primary_whatsapp_txt(&self) -> Option<&ZipEntryMeta> {
        // Prefer _chat.txt at root, otherwise any .txt sorted shortest path first
        if let Some(meta) = self.find_by_ref("_chat.txt") {
            return Some(meta);
        }
        let mut candidates: Vec<&ZipEntryMeta> = self
            .entries
            .iter()
            .filter(|e| e.file_name.to_lowercase().ends_with(".txt"))
            .collect();
        candidates.sort_by_key(|e| e.sanitized_path.len());
        candidates.into_iter().next()
    }

    pub fn find_primary_telegram_json(&self) -> Option<&ZipEntryMeta> {
        if let Some(meta) = self.find_by_ref("result.json") {
            return Some(meta);
        }
        let mut candidates: Vec<&ZipEntryMeta> = self
            .entries
            .iter()
            .filter(|e| e.file_name.to_lowercase().ends_with(".json"))
            .collect();
        candidates.sort_by_key(|e| e.sanitized_path.len());
        candidates.into_iter().next()
    }
}

pub fn validate_archive_size(size_bytes: u64) -> Result<(), ArchiveParseError> {
    if size_bytes > IMPORT_ARCHIVE_MAX_BYTES {
        return Err(ArchiveParseError::ArchiveTooLarge { size_bytes });
    }
    Ok(())
}

/// Validates and normalizes an archive entry path against Zip Slip and control characters.
pub fn sanitize_zip_entry_path(raw: &str) -> Result<String, ArchiveParseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err(ArchiveParseError::UnsafeZipPath {
            path: raw.to_string(),
        });
    }

    // Reject Windows drive prefix like C:foo
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(ArchiveParseError::UnsafeZipPath {
            path: raw.to_string(),
        });
    }

    let mut clean_parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(ArchiveParseError::UnsafeZipPath {
                path: raw.to_string(),
            });
        }
        clean_parts.push(seg);
    }

    if clean_parts.is_empty() {
        return Err(ArchiveParseError::UnsafeZipPath {
            path: raw.to_string(),
        });
    }

    Ok(clean_parts.join("/"))
}

pub fn sanitize_file_name(raw: &str) -> String {
    let base = raw.trim().rsplit(['/', '\\']).next().unwrap_or("file");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "lampiran".to_string()
    } else {
        cleaned
    }
}

pub fn infer_safe_mime_type(file_name: &str) -> Option<&'static str> {
    let ext = file_name.rsplit('.').next()?.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "mp4" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        "mp3" => Some("audio/mpeg"),
        "ogg" | "opus" => Some("audio/ogg"),
        "m4a" | "aac" => Some("audio/mp4"),
        "wav" => Some("audio/wav"),
        "pdf" => Some("application/pdf"),
        "txt" => Some("text/plain"),
        "csv" => Some("text/csv"),
        "doc" => Some("application/msword"),
        "docx" => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        "xls" => Some("application/vnd.ms-excel"),
        "xlsx" => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        "vcf" => Some("text/vcard"),
        _ => None,
    }
}

pub fn is_safe_media_extension(file_name: &str) -> bool {
    infer_safe_mime_type(file_name).is_some()
}

pub fn inspect_zip_archive<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<ZipManifest, ArchiveParseError> {
    let count = archive.len();
    if count > MAX_ZIP_ENTRIES {
        return Err(ArchiveParseError::TooManyZipEntries {
            count,
            max: MAX_ZIP_ENTRIES,
        });
    }

    let mut manifest = ZipManifest::default();
    let mut cumulative_uncompressed: u64 = 0;

    for idx in 0..count {
        let entry = archive
            .by_index(idx)
            .map_err(|e| ArchiveParseError::ZipFormat(e.to_string()))?;

        let raw_name = entry.name().to_string();
        if entry.is_dir() {
            // Still validate directory name for zip-slip!
            let trimmed = raw_name.trim_end_matches('/');
            if !trimmed.is_empty() {
                let _ = sanitize_zip_entry_path(trimmed)?;
            }
            continue;
        }

        let sanitized_path = sanitize_zip_entry_path(&raw_name)?;
        let size_bytes = entry.size();
        cumulative_uncompressed = cumulative_uncompressed.saturating_add(size_bytes);
        if cumulative_uncompressed > MAX_ZIP_UNCOMPRESSED_BYTES {
            return Err(ArchiveParseError::ZipBombSuspected {
                total_bytes: cumulative_uncompressed,
                max_bytes: MAX_ZIP_UNCOMPRESSED_BYTES,
            });
        }

        let file_name = sanitized_path
            .rsplit('/')
            .next()
            .unwrap_or(&sanitized_path)
            .to_string();
        let entry_idx = manifest.entries.len();
        let path_lower = sanitized_path.to_lowercase();
        let name_lower = file_name.to_lowercase();

        manifest.by_path_lower.insert(path_lower, entry_idx);
        manifest
            .by_name_lower
            .entry(name_lower)
            .or_default()
            .push(entry_idx);

        manifest.entries.push(ZipEntryMeta {
            index: idx,
            sanitized_path,
            file_name,
            size_bytes,
        });
    }

    Ok(manifest)
}

/// Reads a single ZIP entry into memory with a strict hard byte cap even if the ZIP header lies.
pub fn read_zip_entry_bounded<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    zip_index: usize,
    max_bytes: u64,
) -> Result<Vec<u8>, ArchiveParseError> {
    let mut entry = archive
        .by_index(zip_index)
        .map_err(|e| ArchiveParseError::ZipFormat(e.to_string()))?;
    let name = entry.name().to_string();

    if entry.size() > max_bytes {
        return Err(ArchiveParseError::ZipEntryTooLarge {
            path: name,
            max_bytes,
        });
    }

    let mut out = Vec::with_capacity(entry.size().min(1024 * 1024) as usize);
    let mut limited = (&mut entry).take(max_bytes + 1);
    limited
        .read_to_end(&mut out)
        .map_err(|e| ArchiveParseError::ZipFormat(e.to_string()))?;

    if out.len() as u64 > max_bytes {
        return Err(ArchiveParseError::ZipEntryTooLarge {
            path: name,
            max_bytes,
        });
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use worker_protocol::IMPORT_ARCHIVE_MAX_BYTES;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;

    fn build_zip_from_entries(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let buf = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn reject_oversize_archive_over_100mb() {
        let err = validate_archive_size(IMPORT_ARCHIVE_MAX_BYTES + 1).unwrap_err();
        assert!(matches!(err, ArchiveParseError::ArchiveTooLarge { .. }));
        assert!(validate_archive_size(IMPORT_ARCHIVE_MAX_BYTES).is_ok());
    }

    #[test]
    fn reject_zip_slip_paths() {
        for bad in [
            "../secret.txt",
            "photos/../../etc/passwd",
            "/etc/shadow",
            "C:\\Users\\evil.png",
            "dir\\file.jpg",
            "",
        ] {
            assert!(
                sanitize_zip_entry_path(bad).is_err(),
                "path '{bad}' should be rejected"
            );
        }
        assert_eq!(
            sanitize_zip_entry_path("photos/IMG_001.jpg").unwrap(),
            "photos/IMG_001.jpg"
        );
    }

    #[test]
    fn reject_zip_exceeding_max_entries_or_bounded_read() {
        let big_payload = vec![b'A'; 4096];
        let zip_bytes = build_zip_from_entries(&[("media/huge.txt", &big_payload)]);
        let mut archive = ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
        let manifest = inspect_zip_archive(&mut archive).unwrap();
        let meta = manifest.find_by_ref("media/huge.txt").unwrap();

        let err = read_zip_entry_bounded(&mut archive, meta.index, 1024).unwrap_err();
        assert!(matches!(err, ArchiveParseError::ZipEntryTooLarge { .. }));

        // Verify many entries limit
        let mut many_entries = Vec::new();
        for i in 0..(MAX_ZIP_ENTRIES + 1) {
            many_entries.push((format!("f_{i}.txt"), b"x".as_slice()));
        }
        let buf = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (n, d) in &many_entries {
            writer.start_file(n.as_str(), opts).unwrap();
            writer.write_all(d).unwrap();
        }
        let too_many_zip = writer.finish().unwrap().into_inner();
        let mut archive2 = ZipArchive::new(Cursor::new(too_many_zip)).unwrap();
        let err2 = inspect_zip_archive(&mut archive2).unwrap_err();
        assert!(matches!(err2, ArchiveParseError::TooManyZipEntries { .. }));
    }

    #[test]
    fn allow_only_safe_media_extensions() {
        assert!(is_safe_media_extension("IMG-2024.jpg"));
        assert!(is_safe_media_extension("PTT-001.opus"));
        assert!(is_safe_media_extension("report.pdf"));
        assert!(!is_safe_media_extension("payload.exe"));
        assert!(!is_safe_media_extension("xss.svg"));
        assert!(!is_safe_media_extension("script.html"));
    }
}
