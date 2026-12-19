use std::sync::OnceLock;

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use regex::Regex;
use worker_protocol::{ImportSource, CHAT_MEDIA_MAX_BYTES};

use crate::model::{
    ArchiveParseError, ImportedArchive, ImportedChat, ImportedEvent, ImportedEventKind,
    ImportedMediaRef,
};
use crate::sanitize::{infer_safe_mime_type, sanitize_file_name, ZipManifest};

fn re_ios_header() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^\[(\d{1,2}[./-]\d{1,2}[./-]\d{2,4}),?\s+(\d{1,2}[:.]\d{2}(?:[:.]\d{2})?(?:\s*[AaPp][Mm])?)\]\s+(.+)$",
        )
        .expect("valid ios regex")
    })
}

fn re_android_header() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(\d{1,2}[./-]\d{1,2}[./-]\d{2,4}),?\s+(\d{1,2}[:.]\d{2}(?:[:.]\d{2})?(?:\s*[AaPp][Mm])?)\s+-\s+(.+)$",
        )
        .expect("valid android regex")
    })
}

fn re_media_filename() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:<attached:\s*([^>]+)>|([^\s<>()]+?\.(?:jpe?g|png|webp|gif|mp4|webm|mov|mp3|ogg|opus|m4a|aac|wav|pdf|txt|csv|docx?|xlsx?|vcf))(?:\s*\((?:file attached|berkas terlampir|dokumen terlampir)\))?)",
        )
        .expect("valid media filename regex")
    })
}

pub fn parse_whatsapp_txt(
    chat_title: &str,
    raw_text: &str,
    zip_manifest: Option<&ZipManifest>,
) -> Result<ImportedArchive, ArchiveParseError> {
    let normalized = clean_unicode_controls(raw_text);
    let mut warnings = Vec::new();
    let mut events: Vec<ImportedEvent> = Vec::new();

    for line in normalized.lines() {
        let trimmed_end = line.trim_end_matches('\r');
        if let Some((date_str, time_str, rest)) = match_header(trimmed_end) {
            let ts_ms = parse_wa_datetime(date_str, time_str).unwrap_or(0);
            let idx = events.len();

            if let Some((sender_raw, body_raw)) = split_sender_and_body(rest) {
                let sender = sender_raw.trim().to_string();
                let body = body_raw.trim();
                let evt = build_sender_event(idx, sender, ts_ms, body, zip_manifest, &mut warnings);
                events.push(evt);
            } else {
                // System event without "Sender: message"
                let sys_body = rest.trim().to_string();
                if !sys_body.is_empty() {
                    events.push(ImportedEvent {
                        index: idx,
                        original_sender: "Sistem WhatsApp".to_string(),
                        original_ts_ms: ts_ms,
                        kind: ImportedEventKind::System { body: sys_body },
                        media: None,
                        source: ImportSource::WhatsApp,
                    });
                }
            }
        } else if let Some(last) = events.last_mut() {
            // Multi-line continuation of previous message
            match &mut last.kind {
                ImportedEventKind::Text { body } => {
                    body.push('\n');
                    body.push_str(trimmed_end);
                }
                ImportedEventKind::System { body } => {
                    if !trimmed_end.trim().is_empty() {
                        body.push('\n');
                        body.push_str(trimmed_end);
                    }
                }
                ImportedEventKind::Media { caption } => {
                    if !trimmed_end.trim().is_empty() {
                        if !caption.is_empty() {
                            caption.push('\n');
                        }
                        caption.push_str(trimmed_end);
                    }
                }
            }
        }
    }

    if events.is_empty() {
        return Err(ArchiveParseError::InvalidFormat(
            "Tidak ditemukan baris pesan WhatsApp yang valid dalam file .txt.".to_string(),
        ));
    }

    let title = if chat_title.trim().is_empty() {
        "Arsip WhatsApp".to_string()
    } else {
        chat_title.trim().to_string()
    };

    Ok(ImportedArchive {
        source: ImportSource::WhatsApp,
        chats: vec![ImportedChat { title, events }],
        warnings,
    })
}

fn build_sender_event(
    index: usize,
    sender: String,
    ts_ms: i64,
    body: &str,
    zip_manifest: Option<&ZipManifest>,
    warnings: &mut Vec<String>,
) -> ImportedEvent {
    if is_deleted_placeholder(body) {
        return ImportedEvent {
            index,
            original_sender: sender,
            original_ts_ms: ts_ms,
            kind: ImportedEventKind::System {
                body: "[Pesan telah dihapus]".to_string(),
            },
            media: None,
            source: ImportSource::WhatsApp,
        };
    }

    if let Some(file_hint) = extract_attached_filename(body) {
        let safe_name = sanitize_file_name(&file_hint);
        if let Some(manifest) = zip_manifest {
            if let Some(meta) = manifest.find_by_ref(&file_hint) {
                if meta.size_bytes > CHAT_MEDIA_MAX_BYTES {
                    warnings.push(format!(
                        "Lampiran '{}' ({} byte) melebihi batas upload 10 MB dan diubah menjadi catatan teks.",
                        meta.file_name, meta.size_bytes
                    ));
                    return ImportedEvent {
                        index,
                        original_sender: sender,
                        original_ts_ms: ts_ms,
                        kind: ImportedEventKind::Text {
                            body: format!("[Media terlalu besar >10 MB dilewati: {}]", meta.file_name),
                        },
                        media: None,
                        source: ImportSource::WhatsApp,
                    };
                }

                if let Some(mime) = infer_safe_mime_type(&meta.file_name) {
                    let caption = strip_attachment_marker(body, &file_hint);
                    return ImportedEvent {
                        index,
                        original_sender: sender,
                        original_ts_ms: ts_ms,
                        kind: ImportedEventKind::Media { caption },
                        media: Some(ImportedMediaRef {
                            archive_path: meta.sanitized_path.clone(),
                            file_name: meta.file_name.clone(),
                            mime_type: mime.to_string(),
                            size_bytes: meta.size_bytes,
                            zip_entry_index: Some(meta.index),
                        }),
                        source: ImportSource::WhatsApp,
                    };
                } else {
                    warnings.push(format!(
                        "Lampiran '{}' memiliki ekstensi non-aman dan dilewati.",
                        meta.file_name
                    ));
                }
            }
        }

        // File referenced in text, but companion zip not supplied or entry missing
        return ImportedEvent {
            index,
            original_sender: sender,
            original_ts_ms: ts_ms,
            kind: ImportedEventKind::Text {
                body: format!("[Lampiran tidak ditemukan di arsip: {safe_name}]"),
            },
            media: None,
            source: ImportSource::WhatsApp,
        };
    }

    if is_media_omitted_placeholder(body) {
        return ImportedEvent {
            index,
            original_sender: sender,
            original_ts_ms: ts_ms,
            kind: ImportedEventKind::System {
                body: "[Media tidak disertakan dalam ekspor]".to_string(),
            },
            media: None,
            source: ImportSource::WhatsApp,
        };
    }

    if body.is_empty() {
        return ImportedEvent {
            index,
            original_sender: sender,
            original_ts_ms: ts_ms,
            kind: ImportedEventKind::System {
                body: "[Pesan kosong]".to_string(),
            },
            media: None,
            source: ImportSource::WhatsApp,
        };
    }

    ImportedEvent {
        index,
        original_sender: sender,
        original_ts_ms: ts_ms,
        kind: ImportedEventKind::Text {
            body: body.to_string(),
        },
        media: None,
        source: ImportSource::WhatsApp,
    }
}

fn clean_unicode_controls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\u{FEFF}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}' => {}
            '\u{00A0}' | '\u{202F}' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

fn match_header(line: &str) -> Option<(&str, &str, &str)> {
    if let Some(caps) = re_ios_header().captures(line) {
        return Some((
            caps.get(1)?.as_str(),
            caps.get(2)?.as_str(),
            caps.get(3)?.as_str(),
        ));
    }
    if let Some(caps) = re_android_header().captures(line) {
        return Some((
            caps.get(1)?.as_str(),
            caps.get(2)?.as_str(),
            caps.get(3)?.as_str(),
        ));
    }
    None
}

fn split_sender_and_body(rest: &str) -> Option<(&str, &str)> {
    let idx = rest.find(": ")?;
    let sender = &rest[..idx];
    // WhatsApp system messages sometimes contain ':' later in URL/time; ensure sender is reasonable
    if sender.trim().is_empty() || sender.contains("http://") || sender.contains("https://") {
        return None;
    }
    Some((sender, &rest[idx + 2..]))
}

fn parse_wa_datetime(date_str: &str, time_str: &str) -> Option<i64> {
    let date_parts: Vec<u32> = date_str
        .split(['/', '.', '-'])
        .filter_map(|p| p.trim().parse::<u32>().ok())
        .collect();
    if date_parts.len() != 3 {
        return None;
    }

    let time_upper = time_str.trim().to_ascii_uppercase();
    let is_pm = time_upper.ends_with("PM");
    let is_am = time_upper.ends_with("AM");
    let has_ampm = is_pm || is_am;

    let time_core = time_upper
        .trim_end_matches("AM")
        .trim_end_matches("PM")
        .trim();
    let t_parts: Vec<u32> = time_core
        .split([':', '.'])
        .filter_map(|p| p.trim().parse::<u32>().ok())
        .collect();
    if t_parts.len() < 2 {
        return None;
    }

    let mut hour = t_parts[0];
    let minute = t_parts[1];
    let second = t_parts.get(2).copied().unwrap_or(0);

    if has_ampm {
        if is_pm && hour < 12 {
            hour += 12;
        } else if is_am && hour == 12 {
            hour = 0;
        }
    }

    let year_raw = date_parts[2] as i32;
    let year = if year_raw < 100 {
        2000 + year_raw
    } else {
        year_raw
    };

    let (day, month) = if date_parts[0] > 12 {
        (date_parts[0], date_parts[1])
    } else if date_parts[1] > 12 {
        (date_parts[1], date_parts[0])
    } else if has_ampm {
        // US export commonly uses m/d/yy with AM/PM
        (date_parts[1], date_parts[0])
    } else {
        // Default dd/mm/yy (ID/EU/intl)
        (date_parts[0], date_parts[1])
    };

    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let time = NaiveTime::from_hms_opt(hour, minute, second)?;
    let ndt = NaiveDateTime::new(date, time);
    Some(DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc).timestamp_millis())
}

fn is_deleted_placeholder(body: &str) -> bool {
    let lower = body.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "this message was deleted"
            | "you deleted this message"
            | "pesan ini telah dihapus"
            | "anda telah menghapus pesan ini"
            | "this message was deleted."
    )
}

fn is_media_omitted_placeholder(body: &str) -> bool {
    let lower = body.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "<media omitted>"
            | "<media tidak disertakan>"
            | "image omitted"
            | "sticker omitted"
            | "audio omitted"
            | "video omitted"
            | "document omitted"
            | "gif omitted"
            | "contact card omitted"
            | "gambar tidak disertakan"
            | "video tidak disertakan"
            | "audio tidak disertakan"
            | "stiker tidak disertakan"
            | "dokumen tidak disertakan"
    )
}

fn extract_attached_filename(body: &str) -> Option<String> {
    let caps = re_media_filename().captures(body)?;
    caps.get(1)
        .or_else(|| caps.get(2))
        .map(|m| m.as_str().trim().to_string())
}

fn strip_attachment_marker(body: &str, file_hint: &str) -> String {
    let cleaned = body
        .replace(&format!("<attached: {file_hint}>"), "")
        .replace(file_hint, "")
        .replace("(file attached)", "")
        .replace("(berkas terlampir)", "")
        .replace("(dokumen terlampir)", "");
    cleaned.trim().to_string()
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::sanitize::inspect_zip_archive;

    #[test]
    fn parse_android_24h_and_multiline() {
        let sample = "\u{FEFF}15/08/24, 14:32 - Budi: Halo!\nBaris kedua pesan.\n15/08/24, 14.35 - Siti: Siap, diterima.";
        let res = parse_whatsapp_txt("Grup Proyek", sample, None).unwrap();
        assert_eq!(res.chats[0].events.len(), 2);
        assert_eq!(res.chats[0].events[0].original_sender, "Budi");
        assert_eq!(
            res.chats[0].events[0].kind,
            ImportedEventKind::Text {
                body: "Halo!\nBaris kedua pesan.".to_string()
            }
        );
        assert_eq!(res.chats[0].events[1].original_sender, "Siti");
    }

    #[test]
    fn parse_ios_bracket_12h_ampm_with_unicode_bidi() {
        let sample = "\u{200E}[8/15/24, 9:05:12\u{202F}PM] Alice: Good evening!\n\u{200F}[8/15/24, 9:06:00 AM] Bob: Morning!";
        let res = parse_whatsapp_txt("Alice", sample, None).unwrap();
        assert_eq!(res.chats[0].events.len(), 2);
        assert_eq!(res.chats[0].events[0].original_sender, "Alice");
        assert!(res.chats[0].events[0].original_ts_ms > res.chats[0].events[1].original_ts_ms);
    }

    #[test]
    fn parse_system_events_correctly() {
        let sample = "01/02/24, 10:00 - Messages and calls are end-to-end encrypted. No one outside of this chat, not even WhatsApp, can read or listen to them.\n01/02/24, 10:01 - Andi created group \"Arsip Kantor\"\n01/02/24, 10:02 - Andi: Halo semua";
        let res = parse_whatsapp_txt("Arsip Kantor", sample, None).unwrap();
        assert_eq!(res.chats[0].events.len(), 3);
        assert!(matches!(
            res.chats[0].events[0].kind,
            ImportedEventKind::System { .. }
        ));
        assert!(matches!(
            res.chats[0].events[1].kind,
            ImportedEventKind::System { .. }
        ));
        assert!(matches!(
            res.chats[0].events[2].kind,
            ImportedEventKind::Text { .. }
        ));
    }

    #[test]
    fn parse_media_omitted_and_companion_zip_match() {
        let buf = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        writer.start_file("IMG-20240815-WA0001.jpg", opts).unwrap();
        writer.write_all(b"fake-jpg").unwrap();
        writer.start_file("PTT-20240815-WA0002.opus", opts).unwrap();
        writer.write_all(b"fake-opus").unwrap();
        let zip_bytes = writer.finish().unwrap().into_inner();

        let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
        let manifest = inspect_zip_archive(&mut archive).unwrap();

        let sample = concat!(
            "15/08/24, 10:00 - Budi: IMG-20240815-WA0001.jpg (file attached)\n",
            "[15/08/24, 10:01:00] Siti: <attached: PTT-20240815-WA0002.opus>\n",
            "15/08/24, 10:02 - Budi: <Media omitted>\n",
            "15/08/24, 10:03 - Siti: sticker omitted\n"
        );

        let res = parse_whatsapp_txt("Media Test", sample, Some(&manifest)).unwrap();
        assert_eq!(res.chats[0].events.len(), 4);

        let ev0 = &res.chats[0].events[0];
        assert_eq!(
            ev0.media.as_ref().unwrap().mime_type,
            "image/jpeg"
        );
        let ev1 = &res.chats[0].events[1];
        assert_eq!(ev1.media.as_ref().unwrap().mime_type, "audio/ogg");

        assert!(matches!(
            res.chats[0].events[2].kind,
            ImportedEventKind::System { .. }
        ));
        assert!(matches!(
            res.chats[0].events[3].kind,
            ImportedEventKind::System { .. }
        ));
    }

    #[test]
    fn parse_deleted_and_empty_messages() {
        let sample = "10/10/24, 08:00 - Budi: This message was deleted\n10/10/24, 08:01 - Siti: Pesan ini telah dihapus\n10/10/24, 08:02 - Budi: ";
        let res = parse_whatsapp_txt("Deleted Test", sample, None).unwrap();
        assert_eq!(res.chats[0].events.len(), 3);
        for ev in &res.chats[0].events {
            assert!(matches!(ev.kind, ImportedEventKind::System { .. }));
        }
    }
}
