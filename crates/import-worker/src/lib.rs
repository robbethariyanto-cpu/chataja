use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::rc::Rc;

use archive_parser::{
    inspect_zip_archive, parse_telegram_json, parse_whatsapp_txt, read_zip_entry_bounded,
    validate_archive_size, ImportedArchive, ImportedEventKind, MAX_PRIMARY_TEXT_BYTES,
};
use js_sys::{Array, ArrayBuffer, Object, Reflect, Uint8Array};
use uuid::Uuid;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent};
use worker_protocol::{
    ErrorCode, ImportSource, ImportWorkerData, ImportWorkerRequest, ImportWorkerRequestKind,
    ImportWorkerResponse, ImportedEventDto, ImportedEventKindDto, ParsedChatSummary, WorkerError,
    CHAT_MEDIA_MAX_BYTES,
};
use zip::ZipArchive;

struct ActiveImportJob {
    archive: ImportedArchive,
    zip_archive: Option<ZipArchive<Cursor<Vec<u8>>>>,
}

fn post_response(resp: &ImportWorkerResponse, transfer_buffers: Vec<ArrayBuffer>) {
    let Ok(global) = js_sys::global().dyn_into::<DedicatedWorkerGlobalScope>() else {
        return;
    };
    let Ok(json) = serde_json::to_string(resp) else {
        return;
    };

    let obj = Object::new();
    let _ = Reflect::set(&obj, &JsValue::from_str("json"), &JsValue::from_str(&json));

    if transfer_buffers.is_empty() {
        let _ = global.post_message(&obj);
        return;
    }

    let js_buffers = Array::new();
    let transfer_list = Array::new();
    for buf in transfer_buffers {
        js_buffers.push(&buf);
        transfer_list.push(&buf);
    }
    let _ = Reflect::set(&obj, &JsValue::from_str("buffers"), &js_buffers);
    let _ = global.post_message_with_transfer(&obj, &transfer_list);
}

#[wasm_bindgen(start)]
pub fn start_import_worker() {
    console_error_panic_hook::set_once();

    let Ok(global) = js_sys::global().dyn_into::<DedicatedWorkerGlobalScope>() else {
        web_sys::console::error_1(&JsValue::from_str(
            "import-worker harus dijalankan di dalam DedicatedWorkerGlobalScope.",
        ));
        return;
    };

    let jobs: Rc<RefCell<HashMap<String, ActiveImportJob>>> = Rc::new(RefCell::new(HashMap::new()));

    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |evt: MessageEvent| {
        let data = evt.data();
        let Some(raw_json) = Reflect::get(&data, &JsValue::from_str("json"))
            .ok()
            .and_then(|v| v.as_string())
        else {
            post_response(
                &ImportWorkerResponse::failure(
                    "",
                    WorkerError::new(
                        ErrorCode::ValidationError,
                        "Pesan ke import-worker tidak memiliki field 'json'.",
                        false,
                        None,
                    ),
                ),
                Vec::new(),
            );
            return;
        };

        let req: ImportWorkerRequest = match serde_json::from_str(&raw_json) {
            Ok(r) => r,
            Err(e) => {
                post_response(
                    &ImportWorkerResponse::failure(
                        "",
                        WorkerError::new(
                            ErrorCode::ValidationError,
                            format!("Permintaan import-worker tidak valid: {e}"),
                            false,
                            None,
                        ),
                    ),
                    Vec::new(),
                );
                return;
            }
        };

        let mut jobs_ref = jobs.borrow_mut();
        match handle_import_request(&mut jobs_ref, req.kind, &data) {
            Ok((resp_data, buffers)) => {
                post_response(&ImportWorkerResponse::success(req.id, resp_data), buffers);
            }
            Err(err) => {
                post_response(&ImportWorkerResponse::failure(req.id, err), Vec::new());
            }
        }
    });

    global.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
}

fn handle_import_request(
    jobs: &mut HashMap<String, ActiveImportJob>,
    kind: ImportWorkerRequestKind,
    msg_data: &JsValue,
) -> Result<(ImportWorkerData, Vec<ArrayBuffer>), WorkerError> {
    match kind {
        ImportWorkerRequestKind::BeginParse {
            job_id,
            source,
            primary_file_name,
            has_primary_buffer,
            has_zip_buffer,
        } => {
            let primary_bytes = if has_primary_buffer {
                Some(extract_named_bytes(msg_data, "primaryBuffer")?)
            } else {
                None
            };
            let zip_bytes = if has_zip_buffer {
                Some(extract_named_bytes(msg_data, "zipBuffer")?)
            } else {
                None
            };

            let total_size = primary_bytes.as_ref().map_or(0, |b| b.len() as u64)
                + zip_bytes.as_ref().map_or(0, |b| b.len() as u64);
            validate_archive_size(total_size).map_err(|e| {
                WorkerError::new(ErrorCode::MediaTooLarge, e.to_string(), false, None)
            })?;

            let (mut zip_archive, manifest) = if let Some(zb) = zip_bytes {
                let mut z = ZipArchive::new(Cursor::new(zb)).map_err(|e| {
                    WorkerError::new(
                        ErrorCode::ValidationError,
                        format!("File ZIP tidak dapat dibuka: {e}"),
                        false,
                        None,
                    )
                })?;
                let m = inspect_zip_archive(&mut z).map_err(|e| {
                    WorkerError::new(ErrorCode::ValidationError, e.to_string(), false, None)
                })?;
                (Some(z), Some(m))
            } else {
                (None, None)
            };

            let primary_text = if let Some(pb) = primary_bytes {
                String::from_utf8(pb).map_err(|_| {
                    WorkerError::new(
                        ErrorCode::ValidationError,
                        "Berkas ekspor utama harus berupa teks UTF-8 valid (.txt / .json).",
                        false,
                        None,
                    )
                })?
            } else if let (Some(z), Some(m)) = (zip_archive.as_mut(), manifest.as_ref()) {
                let entry_meta = match source {
                    ImportSource::WhatsApp => m.find_primary_whatsapp_txt().ok_or_else(|| {
                        WorkerError::new(
                            ErrorCode::ValidationError,
                            "Tidak ditemukan file .txt chat WhatsApp di dalam arsip ZIP.",
                            false,
                            None,
                        )
                    })?,
                    ImportSource::Telegram => m.find_primary_telegram_json().ok_or_else(|| {
                        WorkerError::new(
                            ErrorCode::ValidationError,
                            "Tidak ditemukan file result.json Telegram di dalam arsip ZIP.",
                            false,
                            None,
                        )
                    })?,
                };
                let bytes = read_zip_entry_bounded(z, entry_meta.index, MAX_PRIMARY_TEXT_BYTES)
                    .map_err(|e| {
                        WorkerError::new(ErrorCode::ValidationError, e.to_string(), false, None)
                    })?;
                String::from_utf8(bytes).map_err(|_| {
                    WorkerError::new(
                        ErrorCode::ValidationError,
                        "Berkas chat di dalam ZIP bukan teks UTF-8 valid.",
                        false,
                        None,
                    )
                })?
            } else {
                return Err(WorkerError::new(
                    ErrorCode::ValidationError,
                    "Pilih file ekspor (.txt / .json) atau arsip .zip.",
                    false,
                    None,
                ));
            };

            let default_title = primary_file_name
                .as_deref()
                .map(|n| {
                    n.trim_end_matches(".txt")
                        .trim_end_matches(".json")
                        .trim_end_matches(".zip")
                        .replace("WhatsApp Chat with ", "")
                        .replace("Chat WhatsApp dengan ", "")
                })
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("Arsip {}", source.label()));

            let archive = match source {
                ImportSource::WhatsApp => {
                    parse_whatsapp_txt(&default_title, &primary_text, manifest.as_ref())
                }
                ImportSource::Telegram => parse_telegram_json(&primary_text, manifest.as_ref()),
            }
            .map_err(|e| {
                WorkerError::new(ErrorCode::ValidationError, e.to_string(), false, None)
            })?;

            let chats: Vec<ParsedChatSummary> = archive
                .chats
                .iter()
                .enumerate()
                .map(|(i, c)| ParsedChatSummary {
                    chat_index: i,
                    title: c.title.clone(),
                    total_events: c.events.len(),
                    media_events: c.events.iter().filter(|e| e.media.is_some()).count(),
                })
                .collect();

            let warnings = archive.warnings.clone();
            jobs.insert(
                job_id.clone(),
                ActiveImportJob {
                    archive,
                    zip_archive,
                },
            );

            Ok((
                ImportWorkerData::ArchiveReady {
                    job_id,
                    source,
                    chats,
                    warnings,
                },
                Vec::new(),
            ))
        }

        ImportWorkerRequestKind::ReadBatch {
            job_id,
            chat_index,
            offset,
            limit,
        } => {
            let job = jobs.get_mut(&job_id).ok_or_else(|| {
                WorkerError::new(
                    ErrorCode::NotFound,
                    "Job impor tidak aktif di import-worker.",
                    false,
                    None,
                )
            })?;

            let chat = job.archive.chats.get(chat_index).ok_or_else(|| {
                WorkerError::new(
                    ErrorCode::NotFound,
                    "Indeks chat impor tidak ditemukan.",
                    false,
                    None,
                )
            })?;

            let safe_limit = limit.clamp(1, 50);
            let total = chat.events.len();
            let end = offset.saturating_add(safe_limit).min(total);
            let slice = if offset >= total {
                &[]
            } else {
                &chat.events[offset..end]
            };

            let mut out_events = Vec::with_capacity(slice.len());
            let mut buffers: Vec<ArrayBuffer> = Vec::new();
            let mut batch_warnings = Vec::new();

            for ev in slice {
                let txn_id = format!("imp_{}_{}", job_id, Uuid::new_v4());
                if let Some(media_ref) = &ev.media {
                    let mut extracted_buf_idx = None;
                    if let (Some(zip_idx), Some(z)) =
                        (media_ref.zip_entry_index, job.zip_archive.as_mut())
                    {
                        match read_zip_entry_bounded(z, zip_idx, CHAT_MEDIA_MAX_BYTES) {
                            Ok(bytes) => {
                                let arr = Uint8Array::from(bytes.as_slice());
                                extracted_buf_idx = Some(buffers.len());
                                buffers.push(arr.buffer());
                                // `bytes` dropped immediately at end of block; `arr` transferred out
                            }
                            Err(err) => {
                                batch_warnings.push(format!(
                                    "Gagal ekstrak '{}': {err}",
                                    media_ref.file_name
                                ));
                            }
                        }
                    }

                    if let Some(buf_idx) = extracted_buf_idx {
                        let caption = match &ev.kind {
                            ImportedEventKind::Media { caption } => caption.clone(),
                            ImportedEventKind::Text { body } | ImportedEventKind::System { body } => {
                                body.clone()
                            }
                        };
                        out_events.push(ImportedEventDto {
                            txn_id,
                            original_sender: ev.original_sender.clone(),
                            original_ts_ms: ev.original_ts_ms,
                            kind: ImportedEventKindDto::Media { caption },
                            media_buffer_index: Some(buf_idx),
                            file_name: Some(media_ref.file_name.clone()),
                            mime_type: Some(media_ref.mime_type.clone()),
                            size_bytes: Some(media_ref.size_bytes),
                        });
                    } else {
                        out_events.push(ImportedEventDto {
                            txn_id,
                            original_sender: ev.original_sender.clone(),
                            original_ts_ms: ev.original_ts_ms,
                            kind: ImportedEventKindDto::Text {
                                body: format!("[Lampiran dilewati: {}]", media_ref.file_name),
                            },
                            media_buffer_index: None,
                            file_name: None,
                            mime_type: None,
                            size_bytes: None,
                        });
                    }
                } else {
                    let dto_kind = match &ev.kind {
                        ImportedEventKind::Text { body } => {
                            ImportedEventKindDto::Text { body: body.clone() }
                        }
                        ImportedEventKind::System { body } => {
                            ImportedEventKindDto::System { body: body.clone() }
                        }
                        ImportedEventKind::Media { caption } => ImportedEventKindDto::Text {
                            body: if caption.is_empty() {
                                "[Media]".to_string()
                            } else {
                                caption.clone()
                            },
                        },
                    };
                    out_events.push(ImportedEventDto {
                        txn_id,
                        original_sender: ev.original_sender.clone(),
                        original_ts_ms: ev.original_ts_ms,
                        kind: dto_kind,
                        media_buffer_index: None,
                        file_name: None,
                        mime_type: None,
                        size_bytes: None,
                    });
                }
            }

            Ok((
                ImportWorkerData::Batch {
                    events: out_events,
                    next_offset: end,
                    has_more: end < total,
                    warnings: batch_warnings,
                },
                buffers,
            ))
        }

        ImportWorkerRequestKind::CloseJob { job_id } => {
            jobs.remove(&job_id);
            Ok((ImportWorkerData::Ack {}, Vec::new()))
        }
    }
}

fn extract_named_bytes(msg_data: &JsValue, field: &str) -> Result<Vec<u8>, WorkerError> {
    let val = Reflect::get(msg_data, &JsValue::from_str(field)).map_err(|_| {
        WorkerError::new(
            ErrorCode::ValidationError,
            format!("Field buffer '{field}' tidak ditemukan pada pesan Worker."),
            false,
            None,
        )
    })?;
    let buf: ArrayBuffer = val.dyn_into().map_err(|_| {
        WorkerError::new(
            ErrorCode::ValidationError,
            format!("Field '{field}' bukan ArrayBuffer yang valid."),
            false,
            None,
        )
    })?;
    let view = Uint8Array::new(&buf);
    let mut out = vec![0u8; view.length() as usize];
    view.copy_to(&mut out);
    Ok(out)
}
