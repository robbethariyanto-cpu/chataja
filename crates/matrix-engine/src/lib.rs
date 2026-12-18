mod engine;
mod error;
mod session_store;
pub mod trust;

use std::rc::Rc;

use js_sys::{Object, Reflect};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent};
use worker_protocol::{
    ErrorCode, PushEventKind, WorkerError, WorkerPushEvent, WorkerRequest, WorkerResponse,
};

use crate::engine::MatrixEngine;

fn post_json_message(json: &str) {
    let Ok(global) = js_sys::global().dyn_into::<DedicatedWorkerGlobalScope>() else {
        return;
    };
    let obj = Object::new();
    let _ = Reflect::set(&obj, &JsValue::from_str("json"), &JsValue::from_str(json));
    let _ = global.post_message(&obj);
}

fn send_push(event: PushEventKind) {
    let push_env = WorkerPushEvent::new(event);
    if let Ok(json) = serde_json::to_string(&push_env) {
        post_json_message(&json);
    }
}

fn send_response(resp: &WorkerResponse) {
    if let Ok(json) = serde_json::to_string(resp) {
        post_json_message(&json);
    }
}

#[wasm_bindgen(start)]
pub fn start_worker() {
    console_error_panic_hook::set_once();

    let Ok(global) = js_sys::global().dyn_into::<DedicatedWorkerGlobalScope>() else {
        web_sys::console::error_1(&JsValue::from_str(
            "matrix-engine harus dijalankan di dalam DedicatedWorkerGlobalScope.",
        ));
        return;
    };

    let engine = Rc::new(MatrixEngine::new(Rc::new(send_push)));

    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |evt: MessageEvent| {
        let data = evt.data();
        let json_val = Reflect::get(&data, &JsValue::from_str("json"))
            .ok()
            .and_then(|v| v.as_string());

        let Some(raw_json) = json_val else {
            send_response(&WorkerResponse::failure(
                "",
                WorkerError::new(
                    ErrorCode::ValidationError,
                    "Pesan ke Worker tidak memiliki field 'json'.",
                    false,
                    None,
                ),
            ));
            return;
        };

        let req: WorkerRequest = match serde_json::from_str(&raw_json) {
            Ok(r) => r,
            Err(e) => {
                send_response(&WorkerResponse::failure(
                    "",
                    WorkerError::new(
                        ErrorCode::ValidationError,
                        format!("Payload permintaan Worker tidak valid: {e}"),
                        false,
                        None,
                    ),
                ));
                return;
            }
        };

        let engine_ref = engine.clone();
        spawn_local(async move {
            let resp = match engine_ref.handle_request(req.kind).await {
                Ok(data) => WorkerResponse::success(req.id, data),
                Err(err) => WorkerResponse::failure(req.id, err),
            };
            send_response(&resp);
        });
    });

    global.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
}
