use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use base64::Engine as _;
use eframe::egui;
use fogbreak_craft_mount::{
    HitTestBox, PanelSlice, REQUIRES_COOP_COEP, WgpuSetupMode,
};
use js_sys::{Function, Object, Promise, Reflect, Uint8Array};
use pcbcraft_engine::{Command, catalog, command};
use serde_json::{Value, json};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::prelude::*;

use crate::theme::ThemeMode;

pub const ENGINE_ID: &str = "fogbreak-pcb";
pub const HOST_RPC_KEY: &str = "fogbreakPcbHost";

pub type ActionQueue = Rc<RefCell<VecDeque<QueuedAction>>>;

pub struct HostContext {
    pub app_title: String,
    pub theme: ThemeMode,
    pub dirty: bool,
}

impl Default for HostContext {
    fn default() -> Self {
        Self {
            app_title: "Fogbreak PCB".to_owned(),
            theme: ThemeMode::Dark,
            dirty: false,
        }
    }
}

pub struct QueuedAction {
    pub resolve: Function,
    pub reject: Function,
    pub kind: ActionKind,
}

pub enum ActionKind {
    ExecuteCommand { cmd: String, params: Value },
    ExecuteRaw { method: String, params: Value },
    OpenDocument { bytes: Vec<u8> },
    ExportDocument { format: String, params: Value },
    Screenshot,
    SetTheme { mode: ThemeMode },
    InspectDoc,
    InspectUi,
    HitTest { box_query: HitTestBox, slice: PanelSlice },
    ReadbackReceipt { verb: String, slice: PanelSlice },
}

pub fn json_to_js(value: &Value) -> JsValue {
    match js_sys::JSON::parse(&value.to_string()) {
        Ok(parsed) => parsed,
        Err(_) => JsValue::NULL,
    }
}

pub fn js_to_json(val: &JsValue) -> Value {
    if val.is_null() || val.is_undefined() {
        return json!({});
    }
    match js_sys::JSON::stringify(val) {
        Ok(js_str) => {
            if let Some(s) = js_str.as_string() {
                serde_json::from_str(&s).unwrap_or_else(|_| json!({}))
            } else {
                json!({})
            }
        }
        Err(_) => json!({}),
    }
}

pub fn parse_hit_test_box(
    params: &Value,
    default_slice: PanelSlice,
    default_viewport: Option<&str>,
) -> HitTestBox {
    let f = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .map(|v| v as f32)
    };
    let (mut x, mut y, mut width, mut height) = (
        f("x").unwrap_or(0.0).clamp(0.0, 1.0),
        f("y").unwrap_or(0.0).clamp(0.0, 1.0),
        f("width").unwrap_or(0.0).clamp(0.0, 1.0),
        f("height").unwrap_or(0.0).clamp(0.0, 1.0),
    );
    if let Some(arr) = params.get("bboxNorm").or_else(|| params.get("bbox_norm")).and_then(Value::as_array)
        && arr.len() >= 4
    {
        x = arr[0].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) as f32;
        y = arr[1].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) as f32;
        width = arr[2].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) as f32;
        height = arr[3].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) as f32;
    }
    let slice = params
        .get("panelSlice")
        .or_else(|| params.get("panel_slice"))
        .and_then(Value::as_str)
        .and_then(PanelSlice::parse)
        .unwrap_or(default_slice);
    let viewport_id = params
        .get("viewportId")
        .or_else(|| params.get("viewport_id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| default_viewport.map(str::to_owned));

    HitTestBox {
        x,
        y,
        width,
        height,
        viewport_id,
        panel_slice: Some(slice),
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let next = [a, b, c, d, e, f, g, hh];
        for (dst, add) in h.iter_mut().zip(next) {
            *dst = dst.wrapping_add(add);
        }
    }
    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(hex, "{word:08x}");
    }
    hex
}

fn command_to_json(spec: &Command) -> Value {
    spec.to_json()
}

pub fn dispatch_host_event(suffix: &str, detail: &Value) {
    let Some(win) = web_sys::window() else { return };
    let event_name = format!("{ENGINE_ID}:{suffix}");
    let init = web_sys::CustomEventInit::new();
    init.set_detail(&json_to_js(detail));
    if let Ok(event) = web_sys::CustomEvent::new_with_event_init_dict(&event_name, &init) {
        let target: &web_sys::EventTarget = win.as_ref();
        let _ = target.dispatch_event(&event);
    }
}

pub fn resolve_ok(resolve: &Function, value: &Value) {
    let _ = resolve.call1(&JsValue::NULL, &json_to_js(value));
}

pub fn reject_err(reject: &Function, message: &str) {
    let err = js_sys::Error::new(message);
    let _ = reject.call1(&JsValue::NULL, &err);
}

pub fn enqueue_promise(queue: &ActionQueue, ctx: Option<&egui::Context>, kind: ActionKind) -> Promise {
    let queue = Rc::clone(queue);
    let ctx = ctx.cloned();
    let mut kind = Some(kind);
    Promise::new(&mut |resolve, reject| {
        if let Some(kind) = kind.take() {
            queue.borrow_mut().push_back(QueuedAction { resolve, reject, kind });
            if let Some(ctx) = &ctx {
                ctx.request_repaint();
            }
        }
    })
}

pub fn decode_open_payload(payload: &JsValue) -> Result<Vec<u8>, String> {
    if let Some(text) = payload.as_string() {
        return Ok(text.into_bytes());
    }
    if payload.is_instance_of::<Uint8Array>() {
        return Ok(Uint8Array::new(payload).to_vec());
    }
    if payload.is_object() && !payload.is_null() {
        for key in ["bytes", "data", "buffer"] {
            if let Ok(val) = Reflect::get(payload, &JsValue::from_str(key)) {
                if val.is_instance_of::<Uint8Array>() {
                    return Ok(Uint8Array::new(&val).to_vec());
                }
                if let Some(b64) = val.as_string() {
                    let clean = b64.split(',').next_back().unwrap_or(&b64).trim();
                    return base64::engine::general_purpose::STANDARD
                        .decode(clean)
                        .map_err(|e| format!("invalid base64 payload: {e}"));
                }
            }
        }
        if let Ok(val) = Reflect::get(payload, &JsValue::from_str("base64"))
            && let Some(b64) = val.as_string()
        {
            let clean = b64.split(',').next_back().unwrap_or(&b64).trim();
            return base64::engine::general_purpose::STANDARD
                .decode(clean)
                .map_err(|e| format!("invalid base64 payload: {e}"));
        }
        for key in ["text", "content"] {
            if let Ok(val) = Reflect::get(payload, &JsValue::from_str(key))
                && let Some(text) = val.as_string()
            {
                return Ok(text.into_bytes());
            }
        }
    }
    Err("expected Uint8Array, base64, or { data | bytes | base64 | text }".to_owned())
}

pub fn export_formats_json() -> Value {
    json!({
        "import": ["pc", "zip"],
        "export": ["pc", "zip", "fabrication", "gerber", "pdf"],
    })
}

pub fn all_commands_json() -> Value {
    let items: Vec<Value> = catalog().iter().map(command_to_json).collect();
    Value::Array(items)
}

pub fn describe_command_json(id: &str) -> Result<Value, String> {
    command(id)
        .map(command_to_json)
        .ok_or_else(|| format!("unknown command `{id}`"))
}

pub fn install_host_rpc(queue: ActionQueue, ctx: egui::Context) {
    let Some(win) = web_sys::window() else { return };
    let host_obj = Object::new();

    // Sync commands / listCommands (complete, uncapped catalog)
    let list_fn = Closure::<dyn Fn() -> JsValue>::new(|| json_to_js(&all_commands_json()));
    let _ = Reflect::set(&host_obj, &JsValue::from_str("commands"), list_fn.as_ref());
    let _ = Reflect::set(&host_obj, &JsValue::from_str("listCommands"), list_fn.as_ref());
    list_fn.forget();

    // Sync describeCommand(id)
    let describe_fn = Closure::<dyn Fn(String) -> JsValue>::new(|id: String| match describe_command_json(&id) {
        Ok(v) => json_to_js(&v),
        Err(_) => JsValue::NULL,
    });
    let _ = Reflect::set(&host_obj, &JsValue::from_str("describeCommand"), describe_fn.as_ref());
    describe_fn.forget();

    // Async execute / executeCommand
    let q_exec = Rc::clone(&queue);
    let c_exec = ctx.clone();
    let exec_fn = Closure::<dyn Fn(String, JsValue) -> Promise>::new(move |cmd: String, params: JsValue| {
        enqueue_promise(
            &q_exec,
            Some(&c_exec),
            ActionKind::ExecuteCommand {
                cmd,
                params: js_to_json(&params),
            },
        )
    });
    let _ = Reflect::set(&host_obj, &JsValue::from_str("execute"), exec_fn.as_ref());
    let _ = Reflect::set(&host_obj, &JsValue::from_str("executeCommand"), exec_fn.as_ref());
    exec_fn.forget();

    // Async hitTest(params)
    let q_hit = Rc::clone(&queue);
    let c_hit = ctx.clone();
    let hit_fn = Closure::<dyn Fn(JsValue) -> Promise>::new(move |params: JsValue| {
        let p = js_to_json(&params);
        let box_query = parse_hit_test_box(&p, PanelSlice::Full, None);
        let slice = box_query.panel_slice.unwrap_or(PanelSlice::Full);
        enqueue_promise(&q_hit, Some(&c_hit), ActionKind::HitTest { box_query, slice })
    });
    let _ = Reflect::set(&host_obj, &JsValue::from_str("hitTest"), hit_fn.as_ref());
    hit_fn.forget();

    // Async readbackReceipt(paramsOrVerb)
    let q_rb = Rc::clone(&queue);
    let c_rb = ctx.clone();
    let rb_fn = Closure::<dyn Fn(JsValue) -> Promise>::new(move |params: JsValue| {
        let verb = if let Some(s) = params.as_string() {
            s
        } else {
            js_to_json(&params)
                .get("verb")
                .and_then(Value::as_str)
                .unwrap_or("batch")
                .to_owned()
        };
        enqueue_promise(
            &q_rb,
            Some(&c_rb),
            ActionKind::ReadbackReceipt {
                verb,
                slice: PanelSlice::Full,
            },
        )
    });
    let _ = Reflect::set(&host_obj, &JsValue::from_str("readbackReceipt"), rb_fn.as_ref());
    rb_fn.forget();

    // Async request(method, params)
    let q_req = Rc::clone(&queue);
    let c_req = ctx.clone();
    let req_fn = Closure::<dyn Fn(String, JsValue) -> Promise>::new(move |method: String, params: JsValue| {
        let p = js_to_json(&params);
        match method.as_str() {
            "commands" | "command.list" => Promise::resolve(&json_to_js(&all_commands_json())),
            "command.describe" => {
                let id = p.get("id").and_then(Value::as_str).unwrap_or_default();
                match describe_command_json(id) {
                    Ok(v) => Promise::resolve(&json_to_js(&v)),
                    Err(e) => Promise::reject(&js_sys::Error::new(&e)),
                }
            }
            "io.formats" => Promise::resolve(&json_to_js(&export_formats_json())),
            "selection.hitTest" => {
                let box_query = parse_hit_test_box(&p, PanelSlice::Full, None);
                let slice = box_query.panel_slice.unwrap_or(PanelSlice::Full);
                enqueue_promise(&q_req, Some(&c_req), ActionKind::HitTest { box_query, slice })
            }
            "beforeStop.readbackReceipt" => {
                let verb = p
                    .get("verb")
                    .and_then(Value::as_str)
                    .unwrap_or("batch")
                    .to_owned();
                enqueue_promise(
                    &q_req,
                    Some(&c_req),
                    ActionKind::ReadbackReceipt {
                        verb,
                        slice: PanelSlice::Full,
                    },
                )
            }
            "handoff" | "emitHandoff" => {
                dispatch_host_event("handoff", &p);
                Promise::resolve(&json_to_js(&json!({"ok": true, "emitted": true})))
            }
            _ => enqueue_promise(
                &q_req,
                Some(&c_req),
                ActionKind::ExecuteRaw { method, params: p },
            ),
        }
    });
    let _ = Reflect::set(&host_obj, &JsValue::from_str("request"), req_fn.as_ref());
    req_fn.forget();

    // docInspect / inspect
    let q_doc = Rc::clone(&queue);
    let c_doc = ctx.clone();
    let doc_fn = Closure::<dyn Fn() -> Promise>::new(move || enqueue_promise(&q_doc, Some(&c_doc), ActionKind::InspectDoc));
    let _ = Reflect::set(&host_obj, &JsValue::from_str("docInspect"), doc_fn.as_ref());
    let _ = Reflect::set(&host_obj, &JsValue::from_str("inspect"), doc_fn.as_ref());
    doc_fn.forget();

    // uiInspect
    let q_ui = Rc::clone(&queue);
    let c_ui = ctx.clone();
    let ui_fn = Closure::<dyn Fn() -> Promise>::new(move || enqueue_promise(&q_ui, Some(&c_ui), ActionKind::InspectUi));
    let _ = Reflect::set(&host_obj, &JsValue::from_str("uiInspect"), ui_fn.as_ref());
    ui_fn.forget();

    // screenshot
    let q_shot = Rc::clone(&queue);
    let c_shot = ctx.clone();
    let shot_fn = Closure::<dyn Fn(JsValue) -> Promise>::new(move |_params: JsValue| {
        enqueue_promise(&q_shot, Some(&c_shot), ActionKind::Screenshot)
    });
    let _ = Reflect::set(&host_obj, &JsValue::from_str("screenshot"), shot_fn.as_ref());
    shot_fn.forget();

    // open
    let q_open = Rc::clone(&queue);
    let c_open = ctx.clone();
    let open_fn = Closure::<dyn Fn(JsValue) -> Promise>::new(move |payload: JsValue| match decode_open_payload(&payload) {
        Ok(bytes) => enqueue_promise(&q_open, Some(&c_open), ActionKind::OpenDocument { bytes }),
        Err(e) => Promise::reject(&js_sys::Error::new(&e)),
    });
    let _ = Reflect::set(&host_obj, &JsValue::from_str("open"), open_fn.as_ref());
    open_fn.forget();

    // emitHandoff
    let handoff_fn = Closure::<dyn Fn(JsValue) -> Promise>::new(|payload: JsValue| {
        let detail = js_to_json(&payload);
        dispatch_host_event("handoff", &detail);
        Promise::resolve(&json_to_js(&json!({"ok": true, "emitted": true})))
    });
    let _ = Reflect::set(&host_obj, &JsValue::from_str("emitHandoff"), handoff_fn.as_ref());
    handoff_fn.forget();

    // setTheme
    let q_theme = Rc::clone(&queue);
    let c_theme = ctx.clone();
    let theme_fn = Closure::<dyn Fn(String) -> Promise>::new(move |mode_str: String| {
        match ThemeMode::from_str_opt(&mode_str) {
            Some(mode) => enqueue_promise(&q_theme, Some(&c_theme), ActionKind::SetTheme { mode }),
            None => Promise::reject(&js_sys::Error::new("theme must be 'light' or 'dark'")),
        }
    });
    let _ = Reflect::set(&host_obj, &JsValue::from_str("setTheme"), theme_fn.as_ref());
    theme_fn.forget();

    // io: { formats, import, export }
    let io_obj = Object::new();
    let formats_fn = Closure::<dyn Fn() -> JsValue>::new(|| json_to_js(&export_formats_json()));
    let _ = Reflect::set(&io_obj, &JsValue::from_str("formats"), formats_fn.as_ref());
    formats_fn.forget();

    let q_imp = Rc::clone(&queue);
    let c_imp = ctx.clone();
    let import_fn = Closure::<dyn Fn(JsValue) -> Promise>::new(move |payload: JsValue| match decode_open_payload(&payload) {
        Ok(bytes) => enqueue_promise(&q_imp, Some(&c_imp), ActionKind::OpenDocument { bytes }),
        Err(e) => Promise::reject(&js_sys::Error::new(&e)),
    });
    let _ = Reflect::set(&io_obj, &JsValue::from_str("import"), import_fn.as_ref());
    import_fn.forget();

    let q_exp = queue;
    let c_exp = ctx;
    let export_fn = Closure::<dyn Fn(JsValue) -> Promise>::new(move |opts: JsValue| {
        let params = js_to_json(&opts);
        let format = params
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("pc")
            .trim_start_matches('.')
            .to_ascii_lowercase();
        enqueue_promise(&q_exp, Some(&c_exp), ActionKind::ExportDocument { format, params })
    });
    let _ = Reflect::set(&io_obj, &JsValue::from_str("export"), export_fn.as_ref());
    export_fn.forget();

    let _ = Reflect::set(&host_obj, &JsValue::from_str("io"), &io_obj);
    let _ = Reflect::set(&win, &JsValue::from_str(HOST_RPC_KEY), &host_obj);
}

pub fn build_ready_detail(ctx: &HostContext) -> Value {
    json!({
        "engine": ENGINE_ID,
        "rpcKey": HOST_RPC_KEY,
        "title": ctx.app_title,
        "theme": ctx.theme.as_str(),
        "dirty": ctx.dirty,
        "wgpuMode": WgpuSetupMode::Existing,
        "requiresCoopCoep": REQUIRES_COOP_COEP,
    })
}

pub fn encode_b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
