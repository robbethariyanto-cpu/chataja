use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use worker_protocol::{ImportSource, CHAT_MEDIA_MAX_BYTES};

use crate::model::{
    ArchiveParseError, ImportedArchive, ImportedChat, ImportedEvent, ImportedEventKind,
    ImportedMediaRef,
};
use crate::sanitize::{infer_safe_mime_type, sanitize_file_name, ZipManifest};

#[derive(Debug, Deserialize)]
struct TgRoot {
    // Full export format: { "chats": { "list": [ ... ] } }
    chats: Option<TgChatsWrapper>,
    // Single chat export format: { "name": "...", "messages": [ ... ] }
    name: Option<String>,
    messages: Option<Vec<TgMessage>>,
}

#[derive(Debug, Deserialize)]
struct TgChatsWrapper {
    list: Vec<TgChatObj>,
}

#[derive(Debug, Deserialize)]
struct TgChatObj {
    name: Option<String>,
    messages: Vec<TgMessage>,
}

#[derive(Debug, Deserialize)]
struct TgMessage {
    #[serde(rename = "type")]
    msg_type: Option<String>,
    date: Option<String>,
    date_unixtime: Option<Value>,
    from: Option<String>,
    from_id: Option<String>,
    actor: Option<String>,
    action: Option<String>,
    title: Option<String>,
    text: Option<Value>,
    photo: Option<String>,
    file: Option<String>,
    file_name: Option<String>,
    mime_type: Option<String>,
    media_type: Option<String>,
}

pub fn parse_telegram_json(
    raw_json: &str,
    zip_manifest: Option<&ZipManifest>,
) -> Result<ImportedArchive, ArchiveParseError> {
    let root: TgRoot = serde_json::from_str(raw_json).map_err(|e| {
        ArchiveParseError::InvalidFormat(format!("JSON Telegram tidak valid: {e}"))
    })?;

    let mut warnings = Vec::new();
    let mut chats = Vec::new();

    if let Some(wrapper) = root.chats {
        for chat in wrapper.list {
            let parsed = convert_chat(
                chat.name.unwrap_or_else(|| "Chat Telegram".to_string()),
                chat.messages,
                zip_manifest,
                &mut warnings,
            );
            if !parsed.events.is_empty() {
                chats.push(parsed);
            }
        }
    } else if let Some(messages) = root.messages {
        let parsed = convert_chat(
            root.name.unwrap_or_else(|| "Chat Telegram".to_string()),
            messages,
            zip_manifest,
            &mut warnings,
        );
        if !parsed.events.is_empty() {
            chats.push(parsed);
        }
    } else {
        return Err(ArchiveParseError::InvalidFormat(
            "Struktur result.json Telegram tidak memiliki 'messages' maupun 'chats.list'.".to_string(),
        ));
    }

    if chats.is_empty() {
        return Err(ArchiveParseError::InvalidFormat(
            "Tidak ada pesan Telegram yang dapat diimpor dari berkas JSON.".to_string(),
        ));
    }

    Ok(ImportedArchive {
        source: ImportSource::Telegram,
        chats,
        warnings,
    })
}

fn convert_chat(
    title: String,
    messages: Vec<TgMessage>,
    zip_manifest: Option<&ZipManifest>,
    warnings: &mut Vec<String>,
) -> ImportedChat {
    let mut events = Vec::new();

    for msg in messages {
        let idx = events.len();
        let ts_ms = parse_tg_timestamp(msg.date_unixtime.as_ref(), msg.date.as_deref()).unwrap_or(0);
        let kind_tag = msg.msg_type.as_deref().unwrap_or("message");

        if kind_tag == "service" {
            let actor = msg.actor.unwrap_or_else(|| "Sistem Telegram".to_string());
            let action = msg.action.unwrap_or_else(|| "service_event".to_string());
            let desc = match action.as_str() {
                "create_group" | "create_channel" => {
                    let t = msg.title.unwrap_or_default();
                    format!("{actor} membuat grup {t}").trim().to_string()
                }
                "edit_group_title" => {
                    let t = msg.title.unwrap_or_default();
                    format!("{actor} mengubah judul grup menjadi {t}").trim().to_string()
                }
                "invite_members" => format!("{actor} mengundang anggota ke grup"),
                "remove_members" => format!("{actor} mengeluarkan/meninggalkan anggota grup"),
                "pin_message" => format!("{actor} menyematkan sebuah pesan"),
                other => format!("{actor} melakukan aksi: {other}"),
            };
            events.push(ImportedEvent {
                index: idx,
                original_sender: actor,
                original_ts_ms: ts_ms,
                kind: ImportedEventKind::System { body: desc },
                media: None,
                source: ImportSource::Telegram,
            });
            continue;
        }

        let sender = msg
            .from
            .or(msg.from_id)
            .unwrap_or_else(|| "Pengguna Telegram".to_string());
        let text_body = extract_tg_text(msg.text.as_ref());

        // Check photo or file attachment
        let media_path = msg.photo.as_deref().or(msg.file.as_deref());
        if let Some(raw_path) = media_path {
            // Telegram Desktop sometimes marks unexported media with placeholder strings
            if raw_path.starts_with("(File not included")
                || raw_path.starts_with("(File unavailable")
            {
                let note = if text_body.is_empty() {
                    format!("[Media Telegram tidak disertakan: {raw_path}]")
                } else {
                    format!("{text_body}\n[Media tidak disertakan: {raw_path}]")
                };
                events.push(ImportedEvent {
                    index: idx,
                    original_sender: sender,
                    original_ts_ms: ts_ms,
                    kind: ImportedEventKind::Text { body: note },
                    media: None,
                    source: ImportSource::Telegram,
                });
                continue;
            }

            if let Some(manifest) = zip_manifest {
                if let Some(meta) = manifest.find_by_ref(raw_path) {
                    if meta.size_bytes > CHAT_MEDIA_MAX_BYTES {
                        warnings.push(format!(
                            "Lampiran Telegram '{}' ({} byte) melebihi batas 10 MB dan dilewati.",
                            meta.file_name, meta.size_bytes
                        ));
                        events.push(ImportedEvent {
                            index: idx,
                            original_sender: sender,
                            original_ts_ms: ts_ms,
                            kind: ImportedEventKind::Text {
                                body: if text_body.is_empty() {
                                    format!("[Media >10 MB dilewati: {}]", meta.file_name)
                                } else {
                                    format!("{text_body}\n[Media >10 MB dilewati: {}]", meta.file_name)
                                },
                            },
                            media: None,
                            source: ImportSource::Telegram,
                        });
                        continue;
                    }

                    let preferred_name = msg
                        .file_name
                        .as_deref()
                        .map(sanitize_file_name)
                        .unwrap_or_else(|| meta.file_name.clone());

                    let mime = msg
                        .mime_type
                        .clone()
                        .filter(|m| !m.trim().is_empty())
                        .or_else(|| {
                            infer_safe_mime_type(&meta.file_name).map(|s| s.to_string())
                        })
                        .or_else(|| {
                            if msg.media_type.as_deref() == Some("voice_message") {
                                Some("audio/ogg".to_string())
                            } else {
                                None
                            }
                        });

                    if let Some(mime_type) = mime {
                        events.push(ImportedEvent {
                            index: idx,
                            original_sender: sender,
                            original_ts_ms: ts_ms,
                            kind: ImportedEventKind::Media { caption: text_body },
                            media: Some(ImportedMediaRef {
                                archive_path: meta.sanitized_path.clone(),
                                file_name: preferred_name,
                                mime_type,
                                size_bytes: meta.size_bytes,
                                zip_entry_index: Some(meta.index),
                            }),
                            source: ImportSource::Telegram,
                        });
                        continue;
                    }
                }
            }

            // Companion zip absent or entry missing -> preserve metadata as text
            let display_name = msg
                .file_name
                .as_deref()
                .map(sanitize_file_name)
                .unwrap_or_else(|| sanitize_file_name(raw_path));
            let body = if text_body.is_empty() {
                format!("[Lampiran Telegram: {display_name}]")
            } else {
                format!("{text_body}\n[Lampiran Telegram: {display_name}]")
            };
            events.push(ImportedEvent {
                index: idx,
                original_sender: sender,
                original_ts_ms: ts_ms,
                kind: ImportedEventKind::Text { body },
                media: None,
                source: ImportSource::Telegram,
            });
            continue;
        }

        if text_body.trim().is_empty() {
            events.push(ImportedEvent {
                index: idx,
                original_sender: sender,
                original_ts_ms: ts_ms,
                kind: ImportedEventKind::System {
                    body: "[Pesan kosong]".to_string(),
                },
                media: None,
                source: ImportSource::Telegram,
            });
        } else {
            events.push(ImportedEvent {
                index: idx,
                original_sender: sender,
                original_ts_ms: ts_ms,
                kind: ImportedEventKind::Text { body: text_body },
                media: None,
                source: ImportSource::Telegram,
            });
        }
    }

    ImportedChat { title, events }
}

fn extract_tg_text(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let mut out = String::new();
            for item in items {
                match item {
                    Value::String(s) => out.push_str(s),
                    Value::Object(map) => {
                        if let Some(Value::String(t)) = map.get("text") {
                            out.push_str(t);
                        }
                    }
                    _ => {}
                }
            }
            out
        }
        _ => String::new(),
    }
}

fn parse_tg_timestamp(unixtime: Option<&Value>, iso_date: Option<&str>) -> Option<i64> {
    if let Some(u) = unixtime {
        if let Some(secs) = u.as_i64() {
            return Some(secs * 1000);
        }
        if let Some(s) = u.as_str() {
            if let Ok(secs) = s.trim().parse::<i64>() {
                return Some(secs * 1000);
            }
        }
    }
    if let Some(d) = iso_date {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(d.trim(), "%Y-%m-%dT%H:%M:%S") {
            return Some(DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc).timestamp_millis());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::sanitize::inspect_zip_archive;

    #[test]
    fn parse_single_chat_normal() {
        let json = r#"{
            "name": "Budi Santoso",
            "type": "personal_chat",
            "messages": [
                {
                    "id": 1,
                    "type": "message",
                    "date": "2024-08-15T10:20:00",
                    "date_unixtime": "1723717200",
                    "from": "Budi",
                    "text": "Halo dari Telegram!"
                }
            ]
        }"#;
        let archive = parse_telegram_json(json, None).unwrap();
        assert_eq!(archive.chats.len(), 1);
        assert_eq!(archive.chats[0].title, "Budi Santoso");
        assert_eq!(archive.chats[0].events[0].original_ts_ms, 1723717200 * 1000);
        assert_eq!(
            archive.chats[0].events[0].kind,
            ImportedEventKind::Text {
                body: "Halo dari Telegram!".to_string()
            }
        );
    }

    #[test]
    fn parse_multi_chat_export_list() {
        let json = r#"{
            "chats": {
                "list": [
                    {
                        "name": "Chat A",
                        "messages": [{"type":"message","date_unixtime":"1700000000","from":"A","text":"Satu"}]
                    },
                    {
                        "name": "Chat B",
                        "messages": [{"type":"message","date_unixtime":"1700000100","from":"B","text":"Dua"}]
                    }
                ]
            }
        }"#;
        let archive = parse_telegram_json(json, None).unwrap();
        assert_eq!(archive.chats.len(), 2);
        assert_eq!(archive.chats[1].title, "Chat B");
    }

    #[test]
    fn parse_mixed_text_entities_array() {
        let json = r#"{
            "name": "Entitas",
            "messages": [
                {
                    "type": "message",
                    "date": "2024-01-01T00:00:00",
                    "from": "Admin",
                    "text": [
                        "Cek tautan ",
                        {"type": "link", "text": "https://example.com"},
                        " oleh ",
                        {"type": "mention", "text": "@budi"}
                    ]
                }
            ]
        }"#;
        let archive = parse_telegram_json(json, None).unwrap();
        assert_eq!(
            archive.chats[0].events[0].kind,
            ImportedEventKind::Text {
                body: "Cek tautan https://example.com oleh @budi".to_string()
            }
        );
    }

    #[test]
    fn parse_service_events() {
        let json = r#"{
            "name": "Grup Kerja",
            "messages": [
                {
                    "type": "service",
                    "date_unixtime": 1700000005,
                    "actor": "Andi",
                    "action": "create_group",
                    "title": "Grup Kerja"
                }
            ]
        }"#;
        let archive = parse_telegram_json(json, None).unwrap();
        assert!(matches!(
            archive.chats[0].events[0].kind,
            ImportedEventKind::System { .. }
        ));
    }

    #[test]
    fn parse_media_photo_file_and_empty_message() {
        let buf = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        writer.start_file("photos/photo_1.jpg", opts).unwrap();
        writer.write_all(b"img-data").unwrap();
        let zip_bytes = writer.finish().unwrap().into_inner();
        let mut zip = zip::ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
        let manifest = inspect_zip_archive(&mut zip).unwrap();

        let json = r#"{
            "name": "Media Chat",
            "messages": [
                {
                    "type": "message",
                    "date_unixtime": "1700000010",
                    "from": "Siti",
                    "photo": "photos/photo_1.jpg",
                    "text": "Foto dokumen"
                },
                {
                    "type": "message",
                    "date_unixtime": "1700000020",
                    "from": "Siti",
                    "text": ""
                }
            ]
        }"#;

        let archive = parse_telegram_json(json, Some(&manifest)).unwrap();
        assert_eq!(archive.chats[0].events.len(), 2);
        let ev0 = &archive.chats[0].events[0];
        assert_eq!(
            ev0.kind,
            ImportedEventKind::Media {
                caption: "Foto dokumen".to_string()
            }
        );
        assert_eq!(ev0.media.as_ref().unwrap().mime_type, "image/jpeg");
        assert!(matches!(
            archive.chats[0].events[1].kind,
            ImportedEventKind::System { .. }
        ));
    }
}
