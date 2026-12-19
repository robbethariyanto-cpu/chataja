use js_sys::ArrayBuffer;
use leptos::prelude::*;
use send_wrapper::SendWrapper;
use uuid::Uuid;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{File, HtmlInputElement};
use worker_protocol::{
    ImportPhase, ImportSource, ImportWorkerData, ImportWorkerRequestKind, RequestKind, ResponseData,
    IMPORT_ARCHIVE_MAX_BYTES,
};

use crate::import_store::{
    delete_import_job, list_pending_import_jobs, save_import_job, ImportJobRecord,
};
use crate::import_worker_client::ImportWorkerClient;
use crate::state::{AppState, ImportProgressUi};
use crate::tab_leader::TabRole;

const IMPORT_BATCH_SIZE: usize = 25;

#[component]
pub fn ImportModal(state: AppState) -> impl IntoView {
    let open_sig = state.import_modal_open;
    let tab_role_sig = state.tab_role;
    let progress_sig = state.import_progress;

    let selected_source = RwSignal::new(ImportSource::WhatsApp);
    let primary_file: RwSignal<Option<SendWrapper<File>>> = RwSignal::new(None);
    let zip_file: RwSignal<Option<SendWrapper<File>>> = RwSignal::new(None);
    let primary_name = RwSignal::new(Option::<String>::None);
    let zip_name = RwSignal::new(Option::<String>::None);

    let running = RwSignal::new(false);
    let error_msg = RwSignal::new(Option::<String>::None);
    let warnings_list = RwSignal::new(Vec::<String>::new());
    let summary_msg = RwSignal::new(Option::<String>::None);
    let pending_jobs = RwSignal::new(Vec::<ImportJobRecord>::new());
    let resume_target: RwSignal<Option<ImportJobRecord>> = RwSignal::new(None);

    // Refresh pending resume checkpoints whenever modal opens
    Effect::new(move |_| {
        if open_sig.get() {
            leptos::task::spawn_local(async move {
                if let Ok(jobs) = list_pending_import_jobs().await {
                    pending_jobs.set(jobs);
                }
            });
        }
    });

    let on_primary_change = move |ev: web_sys::Event| {
        let input: HtmlInputElement = event_target(&ev);
        let Some(files) = input.files() else {
            return;
        };
        if let Some(f) = files.get(0) {
            primary_name.set(Some(format!(
                "{} ({:.2} MB)",
                f.name(),
                f.size() / (1024.0 * 1024.0)
            )));
            primary_file.set(Some(SendWrapper::new(f)));
            error_msg.set(None);
        }
    };

    let on_zip_change = move |ev: web_sys::Event| {
        let input: HtmlInputElement = event_target(&ev);
        let Some(files) = input.files() else {
            return;
        };
        if let Some(f) = files.get(0) {
            zip_name.set(Some(format!(
                "{} ({:.2} MB)",
                f.name(),
                f.size() / (1024.0 * 1024.0)
            )));
            zip_file.set(Some(SendWrapper::new(f)));
            error_msg.set(None);
        }
    };

    let on_start_import = {
        let state = state.clone();
        move |_| {
            if running.get_untracked() {
                return;
            }
            if tab_role_sig.get_untracked() != TabRole::Leader {
                error_msg.set(Some(
                    "Tab ini berstatus follower. Klik 'Gunakan Tab Ini' pada banner atas sebelum memulai impor."
                        .to_string(),
                ));
                return;
            }

            let pf = primary_file.get_untracked();
            let zf = zip_file.get_untracked();
            if pf.is_none() && zf.is_none() {
                error_msg.set(Some(
                    "Pilih file ekspor utama (.txt / .json) dan/atau arsip .zip terlebih dahulu."
                        .to_string(),
                ));
                return;
            }

            let total_selected_bytes = pf.as_ref().map_or(0u64, |f| f.size() as u64)
                + zf.as_ref().map_or(0u64, |f| f.size() as u64);
            if total_selected_bytes > IMPORT_ARCHIVE_MAX_BYTES {
                error_msg.set(Some(format!(
                    "Total ukuran file ({:.1} MB) melebihi batas maksimal 100 MB.",
                    total_selected_bytes as f64 / (1024.0 * 1024.0)
                )));
                return;
            }

            let source = resume_target
                .get_untracked()
                .as_ref()
                .map(|r| r.source)
                .unwrap_or_else(|| selected_source.get_untracked());
            let resume_rec = resume_target.get_untracked();

            running.set(true);
            error_msg.set(None);
            warnings_list.set(Vec::new());
            summary_msg.set(None);
            progress_sig.set(Some(ImportProgressUi {
                job_id: "init".to_string(),
                room_id: String::new(),
                phase: ImportPhase::Parsing,
                sent: 0,
                total: 0,
                failed: 0,
                message: Some("Memuat import-worker dan membaca arsip...".to_string()),
            }));

            let st = state.clone();
            leptos::task::spawn_local(async move {
                let res = run_import_pipeline(
                    st.clone(),
                    source,
                    pf,
                    zf,
                    resume_rec,
                    warnings_list,
                )
                .await;

                match res {
                    Ok((created_rooms, total_sent, total_failed)) => {
                        summary_msg.set(Some(format!(
                            "Impor selesai: {created_rooms} room arsip dibuat, {total_sent} pesan terkirim, {total_failed} gagal."
                        )));
                        resume_target.set(None);
                        if let Ok(ResponseData::Rooms(rooms)) =
                            st.worker.request(RequestKind::RoomList {}).await
                        {
                            st.rooms.set(rooms);
                        }
                        if let Ok(jobs) = list_pending_import_jobs().await {
                            pending_jobs.set(jobs);
                        }
                    }
                    Err(err_text) => {
                        error_msg.set(Some(err_text));
                    }
                }
                running.set(false);
            });
        }
    };

    view! {
        {move || {
            if !open_sig.get() {
                return ().into_any();
            }
            let start_cb = on_start_import.clone();
            let is_leader = tab_role_sig.get() == TabRole::Leader;

            view! {
                <div class="modal-backdrop">
                    <div class="modal-card modal-card-wide">
                        <div class="modal-header-row">
                            <h3 class="modal-title" style="margin: 0;">"Impor Arsip Riwayat Chat"</h3>
                            <button
                                type="button"
                                class="btn-secondary btn-sm"
                                disabled=move || running.get()
                                on:click=move |_| {
                                    if !running.get_untracked() {
                                        open_sig.set(false);
                                    }
                                }
                            >
                                "Tutup"
                            </button>
                        </div>

                        <div class="import-warning-box">
                            <strong>"PERINGATAN PENTING: Jangan tutup atau muat ulang tab saat impor berjalan. "</strong>
                            "Kunci E2EE hanya tersimpan di browser ini dan proses berlangsung langsung di perangkat Anda (maksimal 100 MB per arsip)."
                        </div>

                        {(!is_leader).then(|| view! {
                            <div class="error-box">
                                "Tab ini berstatus Follower. Klik tombol 'Gunakan Tab Ini' di banner paling atas sebelum menjalankan impor."
                            </div>
                        })}

                        {move || {
                            let jobs = pending_jobs.get();
                            if jobs.is_empty() || running.get() {
                                return ().into_any();
                            }
                            view! {
                                <div class="resume-section">
                                    <div class="form-label">"Job Impor Tertunda (Dapat Dilanjutkan)"</div>
                                    <For
                                        each=move || pending_jobs.get()
                                        key=|j| j.job_id.clone()
                                        children=move |job| {
                                            let job_resume = job.clone();
                                            let jid_del = job.job_id.clone();
                                            view! {
                                                <div class="resume-card">
                                                    <div>
                                                        <div style="font-weight: 600;">
                                                            {format!("[{}] {}", job.source.label(), job.chat_title)}
                                                        </div>
                                                        <div class="form-hint">
                                                            {format!("Progres tersimpan: {}/{} event · Room {}", job.cursor, job.total_events, job.room_id)}
                                                        </div>
                                                    </div>
                                                    <div style="display: flex; gap: 6px;">
                                                        <button
                                                            type="button"
                                                            class="btn-primary btn-sm"
                                                            on:click=move |_| {
                                                                selected_source.set(job_resume.source);
                                                                resume_target.set(Some(job_resume.clone()));
                                                                error_msg.set(Some(
                                                                    "Pilih kembali file arsip yang sama di bawah lalu klik 'Lanjutkan Impor'."
                                                                        .to_string(),
                                                                ));
                                                            }
                                                        >
                                                            "Lanjutkan"
                                                        </button>
                                                        <button
                                                            type="button"
                                                            class="btn-danger btn-sm"
                                                            on:click=move |_| {
                                                                let id = jid_del.clone();
                                                                leptos::task::spawn_local(async move {
                                                                    let _ = delete_import_job(&id).await;
                                                                    if let Ok(list) = list_pending_import_jobs().await {
                                                                        pending_jobs.set(list);
                                                                    }
                                                                });
                                                            }
                                                        >
                                                            "Hapus"
                                                        </button>
                                                    </div>
                                                </div>
                                            }
                                        }
                                    />
                                </div>
                            }.into_any()
                        }}

                        {move || resume_target.get().map(|r| view! {
                            <div class="banner banner-info" style="margin-bottom: 12px; border-radius: 6px;">
                                <span>
                                    {format!("Mode Resume aktif: '{}' mulai event ke-{}", r.chat_title, r.cursor)}
                                </span>
                                <button
                                    type="button"
                                    class="btn-secondary btn-sm"
                                    disabled=move || running.get()
                                    on:click=move |_| resume_target.set(None)
                                >
                                    "Batal Resume"
                                </button>
                            </div>
                        })}

                        <div class="form-group">
                            <label class="form-label">"Sumber Arsip"</label>
                            <div class="source-tabs">
                                <button
                                    type="button"
                                    class=move || if selected_source.get() == ImportSource::WhatsApp { "btn-primary btn-sm" } else { "btn-secondary btn-sm" }
                                    disabled=move || running.get() || resume_target.get().is_some()
                                    on:click=move |_| selected_source.set(ImportSource::WhatsApp)
                                >
                                    "WhatsApp (Export Chat .txt / .zip)"
                                </button>
                                <button
                                    type="button"
                                    class=move || if selected_source.get() == ImportSource::Telegram { "btn-primary btn-sm" } else { "btn-secondary btn-sm" }
                                    disabled=move || running.get() || resume_target.get().is_some()
                                    on:click=move |_| selected_source.set(ImportSource::Telegram)
                                >
                                    "Telegram Desktop (result.json / .zip)"
                                </button>
                            </div>
                        </div>

                        <div class="form-group">
                            <label class="form-label">
                                {move || match selected_source.get() {
                                    ImportSource::WhatsApp => "File Chat WhatsApp (.txt) — Opsional jika sudah ada di dalam .zip",
                                    ImportSource::Telegram => "File JSON Telegram (result.json) — Opsional jika sudah ada di dalam .zip",
                                }}
                            </label>
                            <input
                                type="file"
                                accept=".txt,.json"
                                disabled=move || running.get()
                                on:change=on_primary_change
                            />
                            {move || primary_name.get().map(|n| view! { <div class="form-hint">{n}</div> })}
                        </div>

                        <div class="form-group">
                            <label class="form-label">"Arsip Media / ZIP Lengkap (.zip, maks 100 MB)"</label>
                            <input
                                type="file"
                                accept=".zip"
                                disabled=move || running.get()
                                on:change=on_zip_change
                            />
                            {move || zip_name.get().map(|n| view! { <div class="form-hint">{n}</div> })}
                        </div>

                        {move || progress_sig.get().map(|p| {
                            let pct = if p.total > 0 {
                                ((p.sent as f64 / p.total as f64) * 100.0).min(100.0) as u32
                            } else {
                                0
                            };
                            let phase_text = match p.phase {
                                ImportPhase::Parsing => "Mem-parse arsip...",
                                ImportPhase::CreatingRoom => "Membuat room E2EE...",
                                ImportPhase::UploadingMedia => "Mengunggah media terenkripsi...",
                                ImportPhase::SendingEvents => "Mengirim riwayat terenkripsi...",
                                ImportPhase::Completed => "Impor selesai",
                                ImportPhase::Failed => "Impor gagal",
                            };
                            view! {
                                <div class="import-progress-box">
                                    <div style="display: flex; justify-content: space-between; font-size: 12.5px; margin-bottom: 6px;">
                                        <span>{p.message.unwrap_or_else(|| phase_text.to_string())}</span>
                                        <span>{format!("{}/{} ({pct}%) · Gagal: {}", p.sent, p.total, p.failed)}</span>
                                    </div>
                                    <div class="progress-track">
                                        <div class="progress-fill" style=format!("width: {pct}%;")></div>
                                    </div>
                                </div>
                            }
                        })}

                        {move || error_msg.get().map(|e| view! {
                            <div class="error-box">{e}</div>
                        })}

                        {move || summary_msg.get().map(|s| view! {
                            <div class="banner banner-info" style="margin-bottom: 12px; border-radius: 6px;">
                                <span>{s}</span>
                            </div>
                        })}

                        {move || {
                            let warns = warnings_list.get();
                            if warns.is_empty() {
                                return ().into_any();
                            }
                            view! {
                                <div class="import-warnings">
                                    <div class="form-label">"Catatan / Peringatan Parser:"</div>
                                    <ul>
                                        {warns.into_iter().take(8).map(|w| view! { <li>{w}</li> }).collect::<Vec<_>>()}
                                    </ul>
                                </div>
                            }.into_any()
                        }}

                        <div class="modal-actions">
                            <button
                                type="button"
                                class="btn-secondary"
                                disabled=move || running.get()
                                on:click=move |_| {
                                    primary_file.set(None);
                                    zip_file.set(None);
                                    primary_name.set(None);
                                    zip_name.set(None);
                                    error_msg.set(None);
                                    summary_msg.set(None);
                                    warnings_list.set(Vec::new());
                                    progress_sig.set(None);
                                }
                            >
                                "Reset"
                            </button>
                            <button
                                type="button"
                                class="btn-primary"
                                disabled=move || running.get() || !is_leader
                                on:click=start_cb
                            >
                                {move || {
                                    if running.get() {
                                        "Mengimpor..."
                                    } else if resume_target.get().is_some() {
                                        "Lanjutkan Impor"
                                    } else {
                                        "Mulai Impor"
                                    }
                                }}
                            </button>
                        </div>
                    </div>
                </div>
            }.into_any()
        }}
    }
}

async fn read_file_array_buffer(file: &File) -> Result<ArrayBuffer, String> {
    let val = JsFuture::from(file.array_buffer())
        .await
        .map_err(|e| format!("Gagal membaca file '{}': {:?}", file.name(), e))?;
    val.dyn_into::<ArrayBuffer>()
        .map_err(|_| "Hasil baca file bukan ArrayBuffer.".to_string())
}

async fn run_import_pipeline(
    state: AppState,
    source: ImportSource,
    primary_file: Option<SendWrapper<File>>,
    zip_file: Option<SendWrapper<File>>,
    resume_rec: Option<ImportJobRecord>,
    warnings_sig: RwSignal<Vec<String>>,
) -> Result<(u32, u32, u32), String> {
    let import_worker = ImportWorkerClient::spawn()?;

    let primary_file_name = primary_file
        .as_ref()
        .map(|f| f.name())
        .or_else(|| zip_file.as_ref().map(|f| f.name()));

    let primary_buf = match primary_file.as_ref() {
        Some(f) => Some(read_file_array_buffer(f).await?),
        None => None,
    };
    let zip_buf = match zip_file.as_ref() {
        Some(f) => Some(read_file_array_buffer(f).await?),
        None => None,
    };

    let job_id = resume_rec
        .as_ref()
        .map(|r| r.job_id.clone())
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let parse_res = import_worker
        .begin_parse(
            ImportWorkerRequestKind::BeginParse {
                job_id: job_id.clone(),
                source,
                primary_file_name,
                has_primary_buffer: primary_buf.is_some(),
                has_zip_buffer: zip_buf.is_some(),
            },
            primary_buf,
            zip_buf,
        )
        .await
        .map_err(|e| {
            import_worker.terminate();
            e.message
        })?;

    let ImportWorkerData::ArchiveReady {
        chats, warnings, ..
    } = parse_res
    else {
        import_worker.terminate();
        return Err("Respons parse dari import-worker tidak valid.".to_string());
    };

    if !warnings.is_empty() {
        warnings_sig.set(warnings);
    }

    let mut created_rooms = 0u32;
    let mut grand_sent = 0u32;
    let mut grand_failed = 0u32;
    let mut resumed_matched = false;
    let chats_count = chats.len();

    for chat in chats {
        let (room_id, mut cursor, mut sent_count, mut failed_count, active_job_id) =
            if let Some(ref rec) = resume_rec {
                if rec.chat_title == chat.title
                    || (chats_count == 1 && rec.total_events == chat.total_events as u32)
                {
                    resumed_matched = true;
                    (
                        rec.room_id.clone(),
                        rec.cursor as usize,
                        rec.sent,
                        rec.failed,
                        rec.job_id.clone(),
                    )
                } else {
                    continue;
                }
            } else {
                state.import_progress.set(Some(ImportProgressUi {
                    job_id: job_id.clone(),
                    room_id: String::new(),
                    phase: ImportPhase::CreatingRoom,
                    sent: 0,
                    total: chat.total_events as u32,
                    failed: 0,
                    message: Some(format!("Membuat room terenkripsi untuk '{}'...", chat.title)),
                }));

                let created = state
                    .worker
                    .request(RequestKind::ImportCreateRoom {
                        chat_name: chat.title.clone(),
                        source,
                        topic: None,
                    })
                    .await
                    .map_err(|e| {
                        import_worker.terminate();
                        e.message
                    })?;

                let ResponseData::RoomCreated(room_summary) = created else {
                    import_worker.terminate();
                    return Err("Gagal membuat room arsip di Matrix.".to_string());
                };
                created_rooms += 1;

                let rid = room_summary.room_id.clone();
                state.rooms.update(|list| {
                    list.insert(0, room_summary);
                });
                state.selected_room_id.set(Some(rid.clone()));

                let chat_job_id = format!("{job_id}_c{}", chat.chat_index);
                let _ = save_import_job(&ImportJobRecord {
                    job_id: chat_job_id.clone(),
                    source,
                    chat_title: chat.title.clone(),
                    room_id: rid.clone(),
                    total_events: chat.total_events as u32,
                    cursor: 0,
                    sent: 0,
                    failed: 0,
                    completed: false,
                    updated_at_ms: js_sys::Date::now() as i64,
                })
                .await;

                (rid, 0usize, 0u32, 0u32, chat_job_id)
            };

        while cursor < chat.total_events {
            if state.tab_role.get_untracked() != TabRole::Leader {
                import_worker.terminate();
                return Err(
                    "Kepemimpinan tab berpindah ke tab lain. Impor dihentikan aman dan dapat dilanjutkan dari checkpoint."
                        .to_string(),
                );
            }

            let (batch_data, media_buffers) = import_worker
                .request_batch(ImportWorkerRequestKind::ReadBatch {
                    job_id: job_id.clone(),
                    chat_index: chat.chat_index,
                    offset: cursor,
                    limit: IMPORT_BATCH_SIZE,
                })
                .await
                .map_err(|e| {
                    import_worker.terminate();
                    e.message
                })?;

            let ImportWorkerData::Batch {
                events,
                next_offset,
                has_more,
                warnings: batch_warns,
            } = batch_data
            else {
                import_worker.terminate();
                return Err("Respons batch import-worker tidak valid.".to_string());
            };

            if !batch_warns.is_empty() {
                warnings_sig.update(|w| w.extend(batch_warns));
            }

            let batch_res = state
                .worker
                .request_with_buffers(
                    RequestKind::ImportSendBatch {
                        job_id: active_job_id.clone(),
                        room_id: room_id.clone(),
                        source,
                        total_events: chat.total_events as u32,
                        base_sent: sent_count,
                        events,
                    },
                    media_buffers,
                )
                .await
                .map_err(|e| {
                    import_worker.terminate();
                    e.message
                })?;

            if let ResponseData::ImportBatchResult {
                sent,
                failed,
                errors,
            } = batch_res
            {
                sent_count += sent;
                failed_count += failed;
                if !errors.is_empty() {
                    warnings_sig.update(|w| w.extend(errors));
                }
            }

            cursor = next_offset;
            let _ = save_import_job(&ImportJobRecord {
                job_id: active_job_id.clone(),
                source,
                chat_title: chat.title.clone(),
                room_id: room_id.clone(),
                total_events: chat.total_events as u32,
                cursor: cursor as u32,
                sent: sent_count,
                failed: failed_count,
                completed: !has_more,
                updated_at_ms: js_sys::Date::now() as i64,
            })
            .await;

            if !has_more {
                break;
            }
        }

        grand_sent += sent_count;
        grand_failed += failed_count;

        let _ = delete_import_job(&active_job_id).await;
        state.import_progress.set(Some(ImportProgressUi {
            job_id: active_job_id,
            room_id,
            phase: ImportPhase::Completed,
            sent: sent_count,
            total: chat.total_events as u32,
            failed: failed_count,
            message: Some(format!("Selesai mengimpor '{}'.", chat.title)),
        }));
    }

    let _ = import_worker
        .request_batch(ImportWorkerRequestKind::CloseJob { job_id })
        .await;
    import_worker.terminate();

    if resume_rec.is_some() && !resumed_matched {
        return Err(
            "Arsip yang dipilih tidak cocok dengan job resume. Pilih file arsip yang sama atau klik 'Batal Resume'."
                .to_string(),
        );
    }

    Ok((created_rooms, grand_sent, grand_failed))
}
