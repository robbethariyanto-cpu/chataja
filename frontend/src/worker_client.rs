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
    ErrorCode, PushEventKind, RequestKind, ResponseData, WorkerError, WorkerPushEvent,
    WorkerRequest, WorkerResponse,
};

const WORKER_BOOT_URL: &str = "/workers/matrix_engine/boot.js";

type PendingMap = Rc<RefCell<HashMap<String, oneshot::Sender<Result<ResponseData, WorkerError>>>>>;

#[derive(Clone)]
pub struct WorkerClient {
    worker: SendWrapper<Worker>,
    pending: SendWrapper<PendingMap>,
}

impl WorkerClient {
    pub fn spawn(on_push: Rc<dyn Fn(PushEventKind)>) -> Result<Self, String> {
        let opts = WorkerOptions::new();
        opts.set_type(WorkerType::Module);
        let worker = Worker::new_with_options(WORKER_BOOT_URL, &opts)
            .map_err(|e| format!("Gagal membuat Web Worker matrix-engine: {:?}", e))?;

        let pending: PendingMap = Rc::new(RefCell::new(HashMap::new()));
        let pending_ref = pending.clone();

        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |evt: MessageEvent| {
            let Some(raw_json) = Reflect::get(&evt.data(), &JsValue::from_str("json"))
                .ok()
                .and_then(|v| v.as_string())
            else {
                return;
            };

            let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_json) else {
                web_sys::console::error_1(&JsValue::from_str(&format!(
                    "JSON dari Worker tidak valid: {raw_json}"
                )));
                return;
            };

            if val.get("event").is_some() {
                match serde_json::from_value::<WorkerPushEvent>(val) {
                    Ok(push_env) => on_push(push_env.event),
                    Err(e) => web_sys::console::error_1(&JsValue::from_str(&format!(
                        "Gagal parse WorkerPushEvent: {e}"
                    ))),
                }
                return;
            }

            match serde_json::from_value::<WorkerResponse>(val) {
                Ok(WorkerResponse::Ok { id, data, .. }) => {
                    if let Some(tx) = pending_ref.borrow_mut().remove(&id) {
                        let _ = tx.send(Ok(data));
                    }
                }
                Ok(WorkerResponse::Err { id, error, .. }) => {
                    if let Some(tx) = pending_ref.borrow_mut().remove(&id) {
                        let _ = tx.send(Err(error));
                    }
                }
                Err(e) => {
                    web_sys::console::error_1(&JsValue::from_str(&format!(
                        "Gagal parse WorkerResponse: {e}"
                    )));
                }
            }
        });

        worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        on_message.forget();

        let on_error = Closure::<dyn FnMut(web_sys::Event)>::new(move |err: web_sys::Event| {
            web_sys::console::error_2(&JsValue::from_str("Worker error:"), &err);
        });
        worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        on_error.forget();

        Ok(Self {
            worker: SendWrapper::new(worker),
            pending: SendWrapper::new(pending),
        })
    }

    pub async fn request(&self, kind: RequestKind) -> Result<ResponseData, WorkerError> {
        self.request_with_buffers(kind, Vec::new()).await
    }

    /// Sends a request with zero-copy transferable `ArrayBuffer` payloads (used for `ImportSendBatch` media).
    pub async fn request_with_buffers(
        &self,
        kind: RequestKind,
        buffers: Vec<ArrayBuffer>,
    ) -> Result<ResponseData, WorkerError> {
        let id = Uuid::new_v4().to_string();
        let envelope = WorkerRequest {
            id: id.clone(),
            kind,
        };
        let json = serde_json::to_string(&envelope).map_err(|e| {
            WorkerError::new(
                ErrorCode::InternalError,
                format!("Gagal serialize request Worker: {e}"),
                false,
                None,
            )
        })?;

        let (tx, rx) = oneshot::channel();
        self.pending.borrow_mut().insert(id.clone(), tx);

        let obj = Object::new();
        if Reflect::set(&obj, &JsValue::from_str("json"), &JsValue::from_str(&json)).is_err() {
            self.pending.borrow_mut().remove(&id);
            return Err(WorkerError::new(
                ErrorCode::InternalError,
                "Gagal menyusun payload pesan ke Web Worker.",
                true,
                None,
            ));
        }

        let post_result = if buffers.is_empty() {
            self.worker.post_message(&obj)
        } else {
            let js_buffers = Array::new();
            let transfer_list = Array::new();
            for buf in buffers {
                js_buffers.push(&buf);
                transfer_list.push(&buf);
            }
            let _ = Reflect::set(&obj, &JsValue::from_str("buffers"), &js_buffers);
            self.worker.post_message_with_transfer(&obj, &transfer_list)
        };

        if post_result.is_err() {
            self.pending.borrow_mut().remove(&id);
            return Err(WorkerError::new(
                ErrorCode::InternalError,
                "Gagal mengirim pesan ke Web Worker.",
                true,
                None,
            ));
        }

        rx.await.map_err(|_| {
            WorkerError::new(
                ErrorCode::InternalError,
                "Kanal respons Web Worker terputus.",
                true,
                None,
            )
        })?
    }
}
