use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use futures_channel::oneshot;
use js_sys::{Array, ArrayBuffer, Object, Reflect};
use send_wrapper::SendWrapper;
use uuid::Uuid;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use web_sys::{MessageEvent, Worker, WorkerOptions, WorkerType};
use worker_protocol::{
    ErrorCode, ImportWorkerData, ImportWorkerRequest, ImportWorkerRequestKind,
    ImportWorkerResponse, WorkerError,
};

const IMPORT_WORKER_BOOT_URL: &str = "/workers/import_worker/boot.js";

type PendingImportResponse = (ImportWorkerData, Vec<ArrayBuffer>);
type PendingImportMap =
    Rc<RefCell<HashMap<String, oneshot::Sender<Result<PendingImportResponse, WorkerError>>>>>;

#[derive(Clone)]
pub struct ImportWorkerClient {
    worker: SendWrapper<Worker>,
    pending: SendWrapper<PendingImportMap>,
}

impl ImportWorkerClient {
    pub fn spawn() -> Result<Self, String> {
        let opts = WorkerOptions::new();
        opts.set_type(WorkerType::Module);
        let worker = Worker::new_with_options(IMPORT_WORKER_BOOT_URL, &opts)
            .map_err(|e| format!("Gagal memuat Web Worker import-worker: {:?}", e))?;

        let pending: PendingImportMap = Rc::new(RefCell::new(HashMap::new()));
        let pending_ref = pending.clone();

        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |evt: MessageEvent| {
            let data = evt.data();
            let Some(raw_json) = Reflect::get(&data, &JsValue::from_str("json"))
                .ok()
                .and_then(|v| v.as_string())
            else {
                return;
            };

            let buffers = extract_buffers(&data);
            match serde_json::from_str::<ImportWorkerResponse>(&raw_json) {
                Ok(ImportWorkerResponse::Ok { id, data, .. }) => {
                    if let Some(tx) = pending_ref.borrow_mut().remove(&id) {
                        let _ = tx.send(Ok((data, buffers)));
                    }
                }
                Ok(ImportWorkerResponse::Err { id, error, .. }) => {
                    if let Some(tx) = pending_ref.borrow_mut().remove(&id) {
                        let _ = tx.send(Err(error));
                    }
                }
                Err(e) => {
                    web_sys::console::error_1(&JsValue::from_str(&format!(
                        "Gagal parse ImportWorkerResponse: {e}"
                    )));
                }
            }
        });

        worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        on_message.forget();

        Ok(Self {
            worker: SendWrapper::new(worker),
            pending: SendWrapper::new(pending),
        })
    }

    pub async fn begin_parse(
        &self,
        kind: ImportWorkerRequestKind,
        primary_buffer: Option<ArrayBuffer>,
        zip_buffer: Option<ArrayBuffer>,
    ) -> Result<ImportWorkerData, WorkerError> {
        let id = Uuid::new_v4().to_string();
        let envelope = ImportWorkerRequest {
            id: id.clone(),
            kind,
        };
        let json = serde_json::to_string(&envelope).map_err(|e| {
            WorkerError::new(
                ErrorCode::InternalError,
                format!("Gagal serialize permintaan import-worker: {e}"),
                false,
                None,
            )
        })?;

        let (tx, rx) = oneshot::channel();
        self.pending.borrow_mut().insert(id.clone(), tx);

        let obj = Object::new();
        let _ = Reflect::set(&obj, &JsValue::from_str("json"), &JsValue::from_str(&json));

        let transfer = Array::new();
        if let Some(pb) = primary_buffer {
            let _ = Reflect::set(&obj, &JsValue::from_str("primaryBuffer"), &pb);
            transfer.push(&pb);
        }
        if let Some(zb) = zip_buffer {
            let _ = Reflect::set(&obj, &JsValue::from_str("zipBuffer"), &zb);
            transfer.push(&zb);
        }

        let res = if transfer.length() > 0 {
            self.worker.post_message_with_transfer(&obj, &transfer)
        } else {
            self.worker.post_message(&obj)
        };

        if res.is_err() {
            self.pending.borrow_mut().remove(&id);
            return Err(WorkerError::new(
                ErrorCode::InternalError,
                "Gagal mengirim file ke import-worker.",
                false,
                None,
            ));
        }

        let (data, _) = rx.await.map_err(|_| {
            WorkerError::new(
                ErrorCode::InternalError,
                "Kanal import-worker terputus.",
                true,
                None,
            )
        })??;

        Ok(data)
    }

    pub async fn request_batch(
        &self,
        kind: ImportWorkerRequestKind,
    ) -> Result<(ImportWorkerData, Vec<ArrayBuffer>), WorkerError> {
        let id = Uuid::new_v4().to_string();
        let envelope = ImportWorkerRequest {
            id: id.clone(),
            kind,
        };
        let json = serde_json::to_string(&envelope).map_err(|e| {
            WorkerError::new(
                ErrorCode::InternalError,
                format!("Gagal serialize permintaan batch import-worker: {e}"),
                false,
                None,
            )
        })?;

        let (tx, rx) = oneshot::channel();
        self.pending.borrow_mut().insert(id.clone(), tx);

        let obj = Object::new();
        let _ = Reflect::set(&obj, &JsValue::from_str("json"), &JsValue::from_str(&json));

        if self.worker.post_message(&obj).is_err() {
            self.pending.borrow_mut().remove(&id);
            return Err(WorkerError::new(
                ErrorCode::InternalError,
                "Gagal mengirim permintaan batch ke import-worker.",
                true,
                None,
            ));
        }

        rx.await.map_err(|_| {
            WorkerError::new(
                ErrorCode::InternalError,
                "Kanal import-worker terputus.",
                true,
                None,
            )
        })?
    }

    pub fn terminate(&self) {
        self.worker.terminate();
    }
}

fn extract_buffers(data: &JsValue) -> Vec<ArrayBuffer> {
    let Ok(raw) = Reflect::get(data, &JsValue::from_str("buffers")) else {
        return Vec::new();
    };
    if raw.is_undefined() || raw.is_null() {
        return Vec::new();
    }
    let Ok(arr) = raw.dyn_into::<Array>() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.length() as usize);
    for item in arr.iter() {
        if let Ok(ab) = item.dyn_into::<ArrayBuffer>() {
            out.push(ab);
        }
    }
    out
}
