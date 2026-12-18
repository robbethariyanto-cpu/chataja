use futures_channel::oneshot;
use serde::{Deserialize, Serialize};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    DedicatedWorkerGlobalScope, Event, IdbDatabase, IdbObjectStore, IdbOpenDbRequest, IdbRequest,
    IdbTransactionMode,
};
use worker_protocol::{ErrorCode, WorkerError};

const DB_NAME: &str = "matrix_archive_session_v1";
const DB_VERSION: u32 = 1;
const STORE_NAME: &str = "session";
const SESSION_KEY: &str = "active_session";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedSessionRecord {
    pub homeserver_url: String,
    pub user_id: String,
    pub device_id: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub next_batch: Option<String>,
}

fn store_err(msg: impl Into<String>) -> WorkerError {
    WorkerError::new(ErrorCode::CryptoStoreError, msg, false, None)
}

fn worker_idb_factory() -> Result<web_sys::IdbFactory, WorkerError> {
    let global: DedicatedWorkerGlobalScope = js_sys::global()
        .dyn_into()
        .map_err(|_| store_err("Worker global scope tidak tersedia"))?;
    global
        .indexed_db()
        .map_err(|e| store_err(format!("IndexedDB tidak dapat diakses di Worker: {e:?}")))?
        .ok_or_else(|| store_err("Browser tidak mendukung IndexedDB di dalam Web Worker"))
}

async fn open_db() -> Result<IdbDatabase, WorkerError> {
    let factory = worker_idb_factory()?;
    let open_req: IdbOpenDbRequest = factory
        .open_with_u32(DB_NAME, DB_VERSION)
        .map_err(|e| store_err(format!("Gagal membuka database sesi IndexedDB: {e:?}")))?;

    let (tx, rx) = oneshot::channel::<Result<IdbDatabase, String>>();
    let tx_cell = std::rc::Rc::new(std::cell::RefCell::new(Some(tx)));

    let open_req_upgrade = open_req.clone();
    let on_upgrade = Closure::once(move |_evt: Event| {
        if let Ok(result) = open_req_upgrade.result() {
            if let Ok(db) = result.dyn_into::<IdbDatabase>() {
                if !db.object_store_names().contains(STORE_NAME) {
                    let _ = db.create_object_store(STORE_NAME);
                }
            }
        }
    });
    open_req.set_onupgradeneeded(Some(on_upgrade.as_ref().unchecked_ref()));

    let open_req_ok = open_req.clone();
    let tx_ok = tx_cell.clone();
    let on_success = Closure::once(move |_evt: Event| {
        if let Some(tx) = tx_ok.borrow_mut().take() {
            let res = open_req_ok
                .result()
                .map_err(|e| format!("{e:?}"))
                .and_then(|v| v.dyn_into::<IdbDatabase>().map_err(|e| format!("{e:?}")));
            let _ = tx.send(res);
        }
    });
    open_req.set_onsuccess(Some(on_success.as_ref().unchecked_ref()));

    let tx_err = tx_cell;
    let on_error = Closure::once(move |_evt: Event| {
        if let Some(tx) = tx_err.borrow_mut().take() {
            let _ = tx.send(Err("Gagal membuka IndexedDB sesi".to_string()));
        }
    });
    open_req.set_onerror(Some(on_error.as_ref().unchecked_ref()));

    let db = rx
        .await
        .map_err(|_| store_err("Channel IndexedDB dibatalkan"))?
        .map_err(store_err)?;

    drop(on_upgrade);
    drop(on_success);
    drop(on_error);
    Ok(db)
}

async fn await_request(req: IdbRequest) -> Result<JsValue, WorkerError> {
    let (tx, rx) = oneshot::channel::<Result<JsValue, String>>();
    let tx_cell = std::rc::Rc::new(std::cell::RefCell::new(Some(tx)));

    let req_ok = req.clone();
    let tx_ok = tx_cell.clone();
    let on_success = Closure::once(move |_evt: Event| {
        if let Some(tx) = tx_ok.borrow_mut().take() {
            let _ = tx.send(req_ok.result().map_err(|e| format!("{e:?}")));
        }
    });
    req.set_onsuccess(Some(on_success.as_ref().unchecked_ref()));

    let tx_err = tx_cell;
    let on_error = Closure::once(move |_evt: Event| {
        if let Some(tx) = tx_err.borrow_mut().take() {
            let _ = tx.send(Err("Operasi IndexedDB gagal".to_string()));
        }
    });
    req.set_onerror(Some(on_error.as_ref().unchecked_ref()));

    let val = rx
        .await
        .map_err(|_| store_err("Channel permintaan IndexedDB terputus"))?
        .map_err(store_err)?;

    drop(on_success);
    drop(on_error);
    Ok(val)
}

pub async fn load_session() -> Result<Option<PersistedSessionRecord>, WorkerError> {
    let db = open_db().await?;
    let tx = db
        .transaction_with_str_and_mode(STORE_NAME, IdbTransactionMode::Readonly)
        .map_err(|e| store_err(format!("Gagal memulai transaksi baca IndexedDB: {e:?}")))?;
    let store: IdbObjectStore = tx
        .object_store(STORE_NAME)
        .map_err(|e| store_err(format!("Object store tidak ditemukan: {e:?}")))?;
    let req = store
        .get(&JsValue::from_str(SESSION_KEY))
        .map_err(|e| store_err(format!("Gagal membaca sesi dari IndexedDB: {e:?}")))?;

    let val = await_request(req).await?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    let json = val
        .as_string()
        .ok_or_else(|| store_err("Format sesi tersimpan tidak valid"))?;
    let rec: PersistedSessionRecord = serde_json::from_str(&json)
        .map_err(|e| store_err(format!("Gagal parse sesi IndexedDB: {e}")))?;
    Ok(Some(rec))
}

pub async fn save_session(record: &PersistedSessionRecord) -> Result<(), WorkerError> {
    let db = open_db().await?;
    let tx = db
        .transaction_with_str_and_mode(STORE_NAME, IdbTransactionMode::Readwrite)
        .map_err(|e| store_err(format!("Gagal memulai transaksi tulis IndexedDB: {e:?}")))?;
    let store: IdbObjectStore = tx
        .object_store(STORE_NAME)
        .map_err(|e| store_err(format!("Object store tidak ditemukan: {e:?}")))?;
    let json = serde_json::to_string(record)
        .map_err(|e| store_err(format!("Gagal serialize sesi: {e}")))?;
    let req = store
        .put_with_key(&JsValue::from_str(&json), &JsValue::from_str(SESSION_KEY))
        .map_err(|e| store_err(format!("Gagal menyimpan sesi ke IndexedDB: {e:?}")))?;
    await_request(req).await?;
    Ok(())
}

pub async fn update_sync_token(next_batch: String) -> Result<(), WorkerError> {
    if let Some(mut rec) = load_session().await? {
        rec.next_batch = Some(next_batch);
        save_session(&rec).await?;
    }
    Ok(())
}

pub async fn clear_session() -> Result<(), WorkerError> {
    let db = open_db().await?;
    let tx = db
        .transaction_with_str_and_mode(STORE_NAME, IdbTransactionMode::Readwrite)
        .map_err(|e| store_err(format!("Gagal memulai transaksi hapus IndexedDB: {e:?}")))?;
    let store: IdbObjectStore = tx
        .object_store(STORE_NAME)
        .map_err(|e| store_err(format!("Object store tidak ditemukan: {e:?}")))?;
    let req = store
        .delete(&JsValue::from_str(SESSION_KEY))
        .map_err(|e| store_err(format!("Gagal menghapus sesi IndexedDB: {e:?}")))?;
    await_request(req).await?;
    Ok(())
}
