use std::cell::RefCell;
use std::rc::Rc;

use futures_channel::oneshot;
use js_sys::Array;
use serde::{Deserialize, Serialize};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use web_sys::{
    IdbDatabase, IdbObjectStore, IdbOpenDbRequest, IdbRequest, IdbTransactionMode,
};
use worker_protocol::ImportSource;

const IMPORT_DB_NAME: &str = "matrix_archive_import_jobs_v1";
const IMPORT_STORE_NAME: &str = "jobs";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportJobRecord {
    pub job_id: String,
    pub source: ImportSource,
    pub chat_title: String,
    pub room_id: String,
    pub total_events: u32,
    pub cursor: u32,
    pub sent: u32,
    pub failed: u32,
    pub completed: bool,
    pub updated_at_ms: i64,
}

async fn open_import_db() -> Result<IdbDatabase, String> {
    let window = web_sys::window().ok_or_else(|| "Window tidak tersedia.".to_string())?;
    let factory = window
        .indexed_db()
        .map_err(|e| format!("Gagal mengakses IndexedDB: {:?}", e))?
        .ok_or_else(|| "IndexedDB tidak didukung di browser ini.".to_string())?;

    let req: IdbOpenDbRequest = factory
        .open_with_u32(IMPORT_DB_NAME, 1)
        .map_err(|e| format!("Gagal membuka DB job impor: {:?}", e))?;

    let req_up = req.clone();
    let on_upgrade = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Ok(result) = req_up.result() {
            if let Ok(db) = result.dyn_into::<IdbDatabase>() {
                let names = db.object_store_names();
                if !names.contains(IMPORT_STORE_NAME) {
                    let _ = db.create_object_store(IMPORT_STORE_NAME);
                }
            }
        }
    });
    req.set_onupgradeneeded(Some(on_upgrade.as_ref().unchecked_ref()));
    on_upgrade.forget();

    let (tx, rx) = oneshot::channel::<Result<IdbDatabase, String>>();
    let tx_cell = Rc::new(RefCell::new(Some(tx)));

    let tx_ok = tx_cell.clone();
    let req_ok = req.clone();
    let on_success = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(sender) = tx_ok.borrow_mut().take() {
            let res = req_ok
                .result()
                .map_err(|e| format!("Result IndexedDB gagal: {:?}", e))
                .and_then(|v| {
                    v.dyn_into::<IdbDatabase>()
                        .map_err(|_| "Objek IndexedDB bukan IdbDatabase.".to_string())
                });
            let _ = sender.send(res);
        }
    });
    req.set_onsuccess(Some(on_success.as_ref().unchecked_ref()));
    on_success.forget();

    let tx_err = tx_cell;
    let on_error = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(sender) = tx_err.borrow_mut().take() {
            let _ = sender.send(Err("Gagal membuka IndexedDB job impor.".to_string()));
        }
    });
    req.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    on_error.forget();

    rx.await.map_err(|_| "Channel IndexedDB terputus.".to_string())?
}

async fn await_idb_request(req: IdbRequest) -> Result<JsValue, String> {
    let (tx, rx) = oneshot::channel::<Result<JsValue, String>>();
    let tx_cell = Rc::new(RefCell::new(Some(tx)));

    let tx_ok = tx_cell.clone();
    let req_ok = req.clone();
    let on_ok = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(sender) = tx_ok.borrow_mut().take() {
            let res = req_ok
                .result()
                .map_err(|e| format!("Error result IndexedDB: {:?}", e));
            let _ = sender.send(res);
        }
    });
    req.set_onsuccess(Some(on_ok.as_ref().unchecked_ref()));
    on_ok.forget();

    let tx_err = tx_cell;
    let on_err = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(sender) = tx_err.borrow_mut().take() {
            let _ = sender.send(Err("Operasi IndexedDB job impor gagal.".to_string()));
        }
    });
    req.set_onerror(Some(on_err.as_ref().unchecked_ref()));
    on_err.forget();

    rx.await.map_err(|_| "Channel request IndexedDB terputus.".to_string())?
}

pub async fn save_import_job(rec: &ImportJobRecord) -> Result<(), String> {
    let db = open_import_db().await?;
    let tx = db
        .transaction_with_str_and_mode(IMPORT_STORE_NAME, IdbTransactionMode::Readwrite)
        .map_err(|e| format!("Gagal membuat transaksi IndexedDB: {:?}", e))?;
    let store: IdbObjectStore = tx
        .object_store(IMPORT_STORE_NAME)
        .map_err(|e| format!("Gagal membuka object store jobs: {:?}", e))?;

    let json = serde_json::to_string(rec).map_err(|e| e.to_string())?;
    let req = store
        .put_with_key(&JsValue::from_str(&json), &JsValue::from_str(&rec.job_id))
        .map_err(|e| format!("Gagal menulis checkpoint impor: {:?}", e))?;
    await_idb_request(req).await?;
    Ok(())
}

pub async fn list_pending_import_jobs() -> Result<Vec<ImportJobRecord>, String> {
    let db = open_import_db().await?;
    let tx = db
        .transaction_with_str_and_mode(IMPORT_STORE_NAME, IdbTransactionMode::Readonly)
        .map_err(|e| format!("Gagal membaca transaksi IndexedDB: {:?}", e))?;
    let store: IdbObjectStore = tx
        .object_store(IMPORT_STORE_NAME)
        .map_err(|e| format!("Gagal membuka object store jobs: {:?}", e))?;

    let req = store
        .get_all()
        .map_err(|e| format!("Gagal membaca daftar job impor: {:?}", e))?;
    let res = await_idb_request(req).await?;
    let arr: Array = res
        .dyn_into()
        .map_err(|_| "Hasil getAll IndexedDB bukan Array.".to_string())?;

    let mut out = Vec::new();
    for item in arr.iter() {
        if let Some(json_str) = item.as_string() {
            if let Ok(rec) = serde_json::from_str::<ImportJobRecord>(&json_str) {
                if !rec.completed {
                    out.push(rec);
                }
            }
        }
    }
    out.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
    Ok(out)
}

pub async fn delete_import_job(job_id: &str) -> Result<(), String> {
    let db = open_import_db().await?;
    let tx = db
        .transaction_with_str_and_mode(IMPORT_STORE_NAME, IdbTransactionMode::Readwrite)
        .map_err(|e| format!("Gagal membuat transaksi delete IndexedDB: {:?}", e))?;
    let store: IdbObjectStore = tx
        .object_store(IMPORT_STORE_NAME)
        .map_err(|e| format!("Gagal membuka object store jobs: {:?}", e))?;
    let req = store
        .delete(&JsValue::from_str(job_id))
        .map_err(|e| format!("Gagal menghapus job impor: {:?}", e))?;
    await_idb_request(req).await?;
    Ok(())
}
