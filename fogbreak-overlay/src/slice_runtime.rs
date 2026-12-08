use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use eframe::egui;
use fogbreak_craft_mount::{
    HitTarget, HitTestBox, HitTestResult, MountLifecycleState, MountOptions, MountRegistry,
    PanelSlice, REQUIRES_COOP_COEP, ReadbackVerifiedReceipt, SliceApp, WgpuSetupMode,
};
use fogbreak_craft_theme::EmbeddedChrome;
use js_sys::{Function, Object, Promise, Reflect};
use pcbcraft_app::PcbApp;
use pcbcraft_engine::persistence::decode_packed;
use serde_json::{Value, json};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::prelude::*;

use crate::host_bridge::{
    ActionKind, ActionQueue, ENGINE_ID, HostContext, all_commands_json, build_ready_detail,
    decode_open_payload, describe_command_json, dispatch_host_event, encode_b64, enqueue_promise,
    export_formats_json, install_host_rpc, js_to_json, json_to_js, parse_hit_test_box, reject_err,
    resolve_ok, sha256_hex,
};
use crate::theme::{self, ThemeMode};

struct PendingScreenshot {
    rx: std::sync::mpsc::Receiver<egui::ColorImage>,
    resolve: Function,
    reject: Function,
}

#[derive(Clone)]
struct SharedWgpuContext {
    instance: eframe::wgpu::Instance,
    adapter: eframe::wgpu::Adapter,
    device: eframe::wgpu::Device,
    queue: eframe::wgpu::Queue,
}

struct SharedPcbState {
    app: Rc<RefCell<PcbApp>>,
    registry: MountRegistry,
    queue: ActionQueue,
    host_ctx: HostContext,
    embedded_chrome: EmbeddedChrome,
    runners: HashMap<String, eframe::WebRunner>,
    contexts: HashMap<String, egui::Context>,
    canvases: HashMap<String, web_sys::HtmlCanvasElement>,
    pending_shots: Vec<PendingScreenshot>,
    last_chrome_dark: Option<bool>,
    last_theme: Option<ThemeMode>,
    ready_emitted: bool,
    last_dirty: bool,
    last_logic_time: f64,
    rpc_installed: bool,
}

thread_local! {
    static SHARED_WGPU: RefCell<Option<SharedWgpuContext>> = const { RefCell::new(None) };
    static SHARED_STATE: RefCell<Option<Rc<RefCell<SharedPcbState>>>> = const { RefCell::new(None) };
    static PENDING_MOUNT_REGISTRY: RefCell<MountRegistry> = RefCell::new(MountRegistry::default());
    static PENDING_QUEUE: RefCell<Option<ActionQueue>> = const { RefCell::new(None) };
}

fn normalize_pcb_slice(slice: PanelSlice) -> PanelSlice {
    match slice {
        PanelSlice::Full
        | PanelSlice::Schematic
        | PanelSlice::PcbLayout
        | PanelSlice::Inspector
        | PanelSlice::Layers => slice,
        _ => PanelSlice::Full,
    }
}

fn query() -> String {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
struct WebDisplay;

impl eframe::egui_wgpu::wgpu::rwh::HasDisplayHandle for WebDisplay {
    fn display_handle(
        &self,
    ) -> Result<
        eframe::egui_wgpu::wgpu::rwh::DisplayHandle<'_>,
        eframe::egui_wgpu::wgpu::rwh::HandleError,
    > {
        Ok(eframe::egui_wgpu::wgpu::rwh::DisplayHandle::web())
    }
}

async fn ensure_shared_wgpu_setup(
    canvas: &web_sys::HtmlCanvasElement,
) -> Result<eframe::egui_wgpu::WgpuSetup, String> {
    if let Some(existing) = SHARED_WGPU.with(|slot| slot.borrow().clone()) {
        return Ok(eframe::egui_wgpu::WgpuSetup::Existing(
            eframe::egui_wgpu::WgpuSetupExisting {
                instance: existing.instance,
                adapter: existing.adapter,
                device: existing.device,
                queue: existing.queue,
            },
        ));
    }

    let mut desc = eframe::wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = if query().contains("webgl") {
        eframe::wgpu::Backends::GL
    } else {
        eframe::wgpu::Backends::PRIMARY | eframe::wgpu::Backends::GL
    };
    desc.display = Some(Box::new(WebDisplay));

    let instance = eframe::wgpu::util::new_instance_with_webgpu_detection(desc).await;
    let surface = instance
        .create_surface(eframe::wgpu::SurfaceTarget::Canvas(canvas.clone()))
        .map_err(|e| format!("failed to create wgpu surface: {e}"))?;
    let adapter = instance
        .request_adapter(&eframe::wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        })
        .await
        .map_err(|e| format!("no shared GPU adapter: {e}"))?;
    let (device, queue) = adapter
        .request_device(&eframe::wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        })
        .await
        .map_err(|e| format!("no shared GPU device: {e}"))?;

    let ctx = SharedWgpuContext {
        instance: instance.clone(),
        adapter: adapter.clone(),
        device: device.clone(),
        queue: queue.clone(),
    };
    SHARED_WGPU.with(|slot| {
        *slot.borrow_mut() = Some(ctx);
    });

    Ok(eframe::egui_wgpu::WgpuSetup::Existing(
        eframe::egui_wgpu::WgpuSetupExisting {
            instance,
            adapter,
            device,
            queue,
        },
    ))
}

fn ensure_queue() -> ActionQueue {
    if let Some(shared) = SHARED_STATE.with(|s| s.borrow().clone())
        && let Ok(st) = shared.try_borrow()
    {
        return Rc::clone(&st.queue);
    }
    PENDING_QUEUE.with(|q| {
        let mut guard = q.borrow_mut();
        if let Some(existing) = guard.as_ref() {
            Rc::clone(existing)
        } else {
            let created = Rc::new(RefCell::new(VecDeque::new()));
            *guard = Some(Rc::clone(&created));
            created
        }
    })
}

fn slice_ctx(handle_id: &str) -> Option<egui::Context> {
    SHARED_STATE.with(|s| {
        let state_rc = s.borrow().clone()?;
        let state = state_rc.try_borrow().ok()?;
        state
            .contexts
            .get(handle_id)
            .cloned()
            .or_else(|| state.contexts.values().next().cloned())
    })
}

struct PcbSliceApp<'a> {
    app: &'a PcbApp,
    slice: PanelSlice,
    embedded: bool,
}

impl<'a> PcbSliceApp<'a> {
    fn new(app: &'a PcbApp, slice: PanelSlice, embedded: bool) -> Self {
        Self {
            app,
            slice,
            embedded,
        }
    }
}

fn norm_from_xy(x: f64, y: f64, min_x: f64, min_y: f64, span_x: f64, span_y: f64) -> [f32; 4] {
    let nx = ((x - min_x) / span_x.max(1.0)).clamp(0.05, 0.90) as f32;
    let ny = ((y - min_y) / span_y.max(1.0)).clamp(0.05, 0.90) as f32;
    [nx, ny, 0.08, 0.08]
}

fn boxes_overlap(a: [f32; 4], q: &HitTestBox) -> bool {
    let ax1 = a[0] + a[2];
    let ay1 = a[1] + a[3];
    let qx1 = q.x + q.width;
    let qy1 = q.y + q.height;
    !(ax1 < q.x || qx1 < a[0] || ay1 < q.y || qy1 < a[1])
}

impl SliceApp for PcbSliceApp<'_> {
    fn engine_id(&self) -> &'static str {
        ENGINE_ID
    }

    fn panel_slice(&self) -> PanelSlice {
        self.slice
    }

    fn set_panel_slice(&mut self, slice: PanelSlice) {
        self.slice = normalize_pcb_slice(slice);
    }

    fn embedded_chrome(&self) -> bool {
        self.embedded
    }

    fn set_embedded_chrome(&mut self, embedded: bool) {
        self.embedded = embedded;
    }

    fn hit_test(&self, query: &HitTestBox) -> HitTestResult {
        let inspected = self.app.session().inspect();
        let mut hits = Vec::new();
        let effective_slice = query.panel_slice.map(normalize_pcb_slice).unwrap_or(self.slice);

        // Collect board footprints and pads.
        if let Some(footprints) = inspected
            .pointer("/project/board/footprints")
            .and_then(Value::as_array)
        {
            let count = footprints.len().max(1);
            for (idx, fp) in footprints.iter().enumerate() {
                let id_str = fp
                    .get("component")
                    .or_else(|| fp.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("footprint-{idx}"));
                let label = fp
                    .get("reference")
                    .or_else(|| fp.get("component"))
                    .or_else(|| fp.get("footprint"))
                    .and_then(Value::as_str)
                    .unwrap_or(&id_str)
                    .to_owned();
                let x = fp
                    .pointer("/position/x_nm")
                    .or_else(|| fp.pointer("/at/x_nm"))
                    .and_then(Value::as_f64)
                    .unwrap_or((idx as f64 + 0.5) * 10_000_000.0);
                let y = fp
                    .pointer("/position/y_nm")
                    .or_else(|| fp.pointer("/at/y_nm"))
                    .and_then(Value::as_f64)
                    .unwrap_or(((idx / 4) as f64 + 0.5) * 10_000_000.0);
                let span = (count as f64 * 10_000_000.0).max(40_000_000.0);
                let bounds = norm_from_xy(x, y, 0.0, 0.0, span, span);
                if boxes_overlap(bounds, query) {
                    hits.push(HitTarget {
                        node_id: id_str.clone(),
                        kind: "footprint".to_owned(),
                        label: label.clone(),
                        bounds_norm: bounds,
                        metadata: json!({
                            "placed": fp.get("placed").cloned().unwrap_or(Value::Bool(true)),
                            "board": fp.get("board").cloned().unwrap_or(Value::Null),
                            "slice": effective_slice.as_str(),
                        }),
                    });
                }
                if let Some(pads) = fp.get("pads").and_then(Value::as_array) {
                    for (pad_idx, pad) in pads.iter().enumerate() {
                        let pad_name = pad
                            .get("number")
                            .or_else(|| pad.get("pad"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("{}", pad_idx + 1));
                        let pad_bounds = [
                            (bounds[0] + (pad_idx as f32 * 0.015)).clamp(0.0, 0.98),
                            bounds[1],
                            0.02,
                            0.02,
                        ];
                        if boxes_overlap(pad_bounds, query) {
                            hits.push(HitTarget {
                                node_id: format!("{id_str}:pad:{pad_name}"),
                                kind: "pad".to_owned(),
                                label: format!("{label}.{pad_name}"),
                                bounds_norm: pad_bounds,
                                metadata: json!({
                                    "footprint": id_str,
                                    "pad": pad_name,
                                    "net": pad.get("net").cloned().unwrap_or(Value::Null),
                                }),
                            });
                        }
                    }
                }
            }
        }

        // Collect electrical nets (board netlist preferred, fallback schematic netlist).
        let nets_arr = inspected
            .pointer("/project/board/netlist/nets")
            .or_else(|| inspected.pointer("/project/netlist/nets"))
            .and_then(Value::as_array);
        if let Some(nets) = nets_arr {
            let total = nets.len().max(1);
            for (idx, net) in nets.iter().enumerate() {
                let name = net
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("net-{idx}"));
                let col = (idx % 6) as f32;
                let row = (idx / 6) as f32;
                let denom = ((total + 5) / 6).max(1) as f32;
                let bounds = [
                    (0.08 + col * 0.14).clamp(0.0, 0.90),
                    (0.10 + (row / denom) * 0.75).clamp(0.0, 0.90),
                    0.12,
                    0.06,
                ];
                if boxes_overlap(bounds, query) {
                    hits.push(HitTarget {
                        node_id: format!("net:{name}"),
                        kind: "net".to_owned(),
                        label: name,
                        bounds_norm: bounds,
                        metadata: json!({
                            "terminals": net.get("terminals").cloned().unwrap_or(Value::Array(Vec::new())),
                            "slice": effective_slice.as_str(),
                        }),
                    });
                }
            }
        }

        // Collect schematic components if none or in schematic slice.
        if matches!(effective_slice, PanelSlice::Schematic | PanelSlice::Full)
            && let Some(components) = inspected.pointer("/project/components").and_then(Value::as_array)
        {
            for (idx, comp) in components.iter().enumerate() {
                let cid = comp
                    .get("id")
                    .or_else(|| comp.get("reference"))
                    .and_then(|v| v.as_str().map(str::to_owned).or_else(|| v.as_u64().map(|n| n.to_string())))
                    .unwrap_or_else(|| format!("component-{idx}"));
                let label = comp
                    .get("reference")
                    .or_else(|| comp.get("value"))
                    .and_then(Value::as_str)
                    .unwrap_or(&cid)
                    .to_owned();
                let bounds = [
                    (0.10 + ((idx % 5) as f32) * 0.16).clamp(0.0, 0.90),
                    (0.12 + ((idx / 5) as f32) * 0.14).clamp(0.0, 0.90),
                    0.10,
                    0.08,
                ];
                if boxes_overlap(bounds, query) {
                    hits.push(HitTarget {
                        node_id: cid,
                        kind: "component".to_owned(),
                        label,
                        bounds_norm: bounds,
                        metadata: comp.clone(),
                    });
                }
            }
        }

        HitTestResult {
            engine_id: ENGINE_ID.to_owned(),
            panel_slice: effective_slice,
            bbox_norm: [query.x, query.y, query.width, query.height],
            hits,
        }
    }

    fn readback_receipt(&self, verb: &str) -> ReadbackVerifiedReceipt {
        let inspected = self.app.session().inspect();
        let ui = self.app.ui_inspect_json();
        let revision = self.app.session().revision();
        let mut failing_invariants = Vec::new();

        if let Some(err) = ui.get("error").and_then(Value::as_str)
            && !err.trim().is_empty()
        {
            failing_invariants.push(format!("ui_error:{err}"));
        }
        if let Some(boards) = inspected.pointer("/project/boards").and_then(Value::as_array) {
            for (idx, board) in boards.iter().enumerate() {
                if board.get("geometry_supported").and_then(Value::as_bool) == Some(false) {
                    failing_invariants.push(format!("board[{idx}].geometry_unsupported"));
                }
            }
        }
        if REQUIRES_COOP_COEP {
            failing_invariants.push("requires_coop_coep_must_be_false".to_owned());
        }

        let canonical = json!({
            "engineId": ENGINE_ID,
            "revision": revision,
            "dirty": self.app.is_dirty(),
            "slice": self.slice.as_str(),
            "project": inspected.get("project").and_then(|p| p.get("name")).cloned().unwrap_or(Value::Null),
            "scope": inspected.get("scope").cloned().unwrap_or(Value::Null),
        });
        let digest = sha256_hex(canonical.to_string().as_bytes());

        ReadbackVerifiedReceipt {
            verb: verb.to_owned(),
            engine_id: ENGINE_ID.to_owned(),
            verified: failing_invariants.is_empty(),
            failing_invariants,
            revision,
            checksum_sha256: Some(digest),
        }
    }
}

struct SliceViewportShell {
    handle_id: String,
    shared: Rc<RefCell<SharedPcbState>>,
    applied_dark: Option<bool>,
}

impl SliceViewportShell {
    fn current_slice_and_chrome(&self) -> (PanelSlice, bool, MountLifecycleState) {
        if let Ok(state) = self.shared.try_borrow()
            && let Some(rec) = state.registry.get(&self.handle_id)
        {
            return (rec.panel_slice, rec.embedded_chrome, rec.state);
        }
        (PanelSlice::Full, true, MountLifecycleState::Mounted)
    }

    fn apply_theme_mode(state: &mut SharedPcbState, ctx: &egui::Context, mode: ThemeMode) {
        state.host_ctx.theme = mode;
        if let Ok(mut app) = state.app.try_borrow_mut() {
            app.set_host_theme(mode.is_dark());
        }
        state.last_theme = None;
        state.last_chrome_dark = None;
        theme::sync_dom_theme(mode);
        theme::apply_theme(ctx, mode);
        dispatch_host_event("theme", &json!({ "theme": mode.as_str() }));
        for slice_ctx in state.contexts.values() {
            slice_ctx.request_repaint();
        }
    }

    fn handle_open(state: &mut SharedPcbState, bytes: Vec<u8>, resolve: &Function, reject: &Function) {
        let open_res = state
            .app
            .try_borrow_mut()
            .map_err(|_| "pcb app state busy".to_owned())
            .and_then(|mut app| app.open_host_bytes(&bytes));
        match open_res {
            Ok(out) => {
                dispatch_host_event("open", &out);
                resolve_ok(resolve, &out);
            }
            Err(err) => {
                let _ = decode_packed(&bytes);
                reject_err(reject, &err);
            }
        }
    }

    fn handle_export(
        state: &SharedPcbState,
        format: &str,
        params: &Value,
        resolve: &Function,
        reject: &Function,
    ) {
        let exp_res = state
            .app
            .try_borrow()
            .map_err(|_| "pcb app state busy".to_owned())
            .and_then(|app| app.export_host_bytes(format, params));
        match exp_res {
            Ok((filename, mime, bytes)) => {
                let out = json!({
                    "filename": filename,
                    "mimeType": mime,
                    "byteLength": bytes.len(),
                    "data": encode_b64(&bytes),
                });
                dispatch_host_event("save", &json!({ "filename": filename, "byteLength": bytes.len() }));
                resolve_ok(resolve, &out);
            }
            Err(e) => reject_err(reject, &e),
        }
    }

    fn request_screenshot(
        state: &mut SharedPcbState,
        ctx: &egui::Context,
        resolve: Function,
        reject: Function,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let repaint = ctx.clone();
        let cb = egui::ScreenshotCallback::new(move |img| {
            let _ = tx.send((*img).clone());
            repaint.request_repaint();
        });
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
        ctx.request_repaint();
        state.pending_shots.push(PendingScreenshot {
            rx,
            resolve,
            reject,
        });
    }

    fn flush_screenshots(state: &mut SharedPcbState) {
        let mut remaining = Vec::with_capacity(state.pending_shots.len());
        for shot in state.pending_shots.drain(..) {
            match shot.rx.try_recv() {
                Ok(image) => {
                    let [w, h] = image.size;
                    let rgba: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
                    resolve_ok(
                        &shot.resolve,
                        &json!({
                            "width": w,
                            "height": h,
                            "rgbaBase64": encode_b64(&rgba),
                        }),
                    );
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => remaining.push(shot),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    reject_err(&shot.reject, "screenshot request cancelled");
                }
            }
        }
        state.pending_shots = remaining;
    }

    fn drain_actions(&self, ctx: &egui::Context) {
        let Ok(mut state) = self.shared.try_borrow_mut() else {
            return;
        };
        let actions: Vec<_> = state.queue.borrow_mut().drain(..).collect();
        for action in actions {
            match action.kind {
                ActionKind::ExecuteCommand { cmd, params } => {
                    let res = state
                        .app
                        .try_borrow_mut()
                        .map_err(|_| "pcb app state busy".to_owned())
                        .and_then(|mut app| app.execute_host_command(&cmd, &params));
                    match res {
                        Ok(val) => resolve_ok(&action.resolve, &val),
                        Err(e) => reject_err(&action.reject, &e),
                    }
                }
                ActionKind::ExecuteRaw { method, params } => match method.as_str() {
                    "doc.inspect" | "session.inspect" => {
                        if let Ok(app) = state.app.try_borrow() {
                            resolve_ok(&action.resolve, &app.session().inspect());
                        } else {
                            reject_err(&action.reject, "pcb app state busy");
                        }
                    }
                    "ui.inspect" => {
                        if let Ok(app) = state.app.try_borrow() {
                            let mut info = app.ui_inspect_json();
                            if let Some(obj) = info.as_object_mut() {
                                obj.insert(
                                    "activeMounts".to_owned(),
                                    json!(state.registry.active_handles()),
                                );
                                obj.insert(
                                    "wgpuSetup".to_owned(),
                                    json!(WgpuSetupMode::Existing),
                                );
                                obj.insert(
                                    "requiresCoopCoep".to_owned(),
                                    json!(REQUIRES_COOP_COEP),
                                );
                            }
                            resolve_ok(&action.resolve, &info);
                        } else {
                            reject_err(&action.reject, "pcb app state busy");
                        }
                    }
                    "theme.set" => {
                        let mode_str = params
                            .get("theme")
                            .or_else(|| params.get("mode"))
                            .and_then(Value::as_str)
                            .unwrap_or("dark");
                        match ThemeMode::from_str_opt(mode_str) {
                            Some(mode) => {
                                Self::apply_theme_mode(&mut state, ctx, mode);
                                resolve_ok(&action.resolve, &json!({ "theme": mode.as_str() }));
                            }
                            None => reject_err(&action.reject, "theme must be 'light' or 'dark'"),
                        }
                    }
                    "io.import" => {
                        let bytes = params
                            .get("base64")
                            .or_else(|| params.get("data"))
                            .and_then(Value::as_str)
                            .map(JsValue::from_str)
                            .map(|v| decode_open_payload(&v));
                        match bytes {
                            Some(Ok(raw)) => {
                                Self::handle_open(&mut state, raw, &action.resolve, &action.reject);
                            }
                            Some(Err(e)) => reject_err(&action.reject, &e),
                            None => reject_err(&action.reject, "missing `data` or `base64`"),
                        }
                    }
                    "io.export" => {
                        let format = params
                            .get("format")
                            .and_then(Value::as_str)
                            .unwrap_or("pc")
                            .trim_start_matches('.')
                            .to_ascii_lowercase();
                        Self::handle_export(&state, &format, &params, &action.resolve, &action.reject);
                    }
                    "selection.hitTest" => {
                        let box_query = parse_hit_test_box(&params, PanelSlice::Full, None);
                        let slice = box_query.panel_slice.unwrap_or(PanelSlice::Full);
                        if let Ok(app) = state.app.try_borrow() {
                            let embedded = state.embedded_chrome.suppress_native_menus();
                            let slice_app = PcbSliceApp::new(&app, slice, embedded);
                            let res = slice_app.hit_test(&box_query);
                            if let Ok(val) = serde_json::to_value(&res) {
                                resolve_ok(&action.resolve, &val);
                            } else {
                                reject_err(&action.reject, "failed to serialize hitTest result");
                            }
                        } else {
                            reject_err(&action.reject, "pcb app state busy");
                        }
                    }
                    "beforeStop.readbackReceipt" => {
                        let verb = params
                            .get("verb")
                            .and_then(Value::as_str)
                            .unwrap_or("batch");
                        if let Ok(app) = state.app.try_borrow() {
                            let embedded = state.embedded_chrome.suppress_native_menus();
                            let slice_app = PcbSliceApp::new(&app, PanelSlice::Full, embedded);
                            let receipt = slice_app.readback_receipt(verb);
                            if let Ok(val) = serde_json::to_value(&receipt) {
                                resolve_ok(&action.resolve, &val);
                            } else {
                                reject_err(&action.reject, "failed to serialize readbackReceipt");
                            }
                        } else {
                            reject_err(&action.reject, "pcb app state busy");
                        }
                    }
                    "screenshot" | "ui.screenshot" => {
                        Self::request_screenshot(&mut state, ctx, action.resolve, action.reject);
                    }
                    "command.run" | "execute" => {
                        let id = params
                            .get("id")
                            .or_else(|| params.get("command"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let p = params.get("params").cloned().unwrap_or_else(|| json!({}));
                        let res = state
                            .app
                            .try_borrow_mut()
                            .map_err(|_| "pcb app state busy".to_owned())
                            .and_then(|mut app| app.execute_host_command(id, &p));
                        match res {
                            Ok(val) => resolve_ok(&action.resolve, &val),
                            Err(e) => reject_err(&action.reject, &e),
                        }
                    }
                    _ => {
                        let res = state
                            .app
                            .try_borrow_mut()
                            .map_err(|_| "pcb app state busy".to_owned())
                            .and_then(|mut app| app.execute_host_command(&method, &params));
                        match res {
                            Ok(val) => resolve_ok(&action.resolve, &val),
                            Err(e) => reject_err(&action.reject, &e),
                        }
                    }
                },
                ActionKind::OpenDocument { bytes } => {
                    Self::handle_open(&mut state, bytes, &action.resolve, &action.reject);
                }
                ActionKind::ExportDocument { format, params } => {
                    Self::handle_export(&state, &format, &params, &action.resolve, &action.reject);
                }
                ActionKind::Screenshot => {
                    Self::request_screenshot(&mut state, ctx, action.resolve, action.reject);
                }
                ActionKind::SetTheme { mode } => {
                    Self::apply_theme_mode(&mut state, ctx, mode);
                    resolve_ok(&action.resolve, &json!({ "theme": mode.as_str() }));
                }
                ActionKind::InspectDoc => {
                    if let Ok(app) = state.app.try_borrow() {
                        resolve_ok(&action.resolve, &app.session().inspect());
                    } else {
                        reject_err(&action.reject, "pcb app state busy");
                    }
                }
                ActionKind::InspectUi => {
                    if let Ok(app) = state.app.try_borrow() {
                        resolve_ok(&action.resolve, &app.ui_inspect_json());
                    } else {
                        reject_err(&action.reject, "pcb app state busy");
                    }
                }
                ActionKind::HitTest { box_query, slice } => {
                    if let Ok(app) = state.app.try_borrow() {
                        let embedded = state.embedded_chrome.suppress_native_menus();
                        let slice_app = PcbSliceApp::new(&app, slice, embedded);
                        let res = slice_app.hit_test(&box_query);
                        if let Ok(val) = serde_json::to_value(&res) {
                            resolve_ok(&action.resolve, &val);
                        } else {
                            reject_err(&action.reject, "failed to serialize hitTest result");
                        }
                    } else {
                        reject_err(&action.reject, "pcb app state busy");
                    }
                }
                ActionKind::ReadbackReceipt { verb, slice } => {
                    if let Ok(app) = state.app.try_borrow() {
                        let embedded = state.embedded_chrome.suppress_native_menus();
                        let slice_app = PcbSliceApp::new(&app, slice, embedded);
                        let receipt = slice_app.readback_receipt(&verb);
                        if let Ok(val) = serde_json::to_value(&receipt) {
                            resolve_ok(&action.resolve, &val);
                        } else {
                            reject_err(&action.reject, "failed to serialize readbackReceipt");
                        }
                    } else {
                        reject_err(&action.reject, "pcb app state busy");
                    }
                }
            }
        }
        Self::flush_screenshots(&mut state);
    }

    fn draw_slice_panel(
        app: &mut PcbApp,
        ui: &mut egui::Ui,
        slice: PanelSlice,
        embedded_chrome: bool,
        mode: ThemeMode,
    ) {
        let pal = mode.palette();
        let bg = egui::Color32::from_rgb(pal.background[0], pal.background[1], pal.background[2]);
        let surface = egui::Color32::from_rgb(pal.surface[0], pal.surface[1], pal.surface[2]);
        let ink = egui::Color32::from_rgb(pal.text[0], pal.text[1], pal.text[2]);
        let muted = egui::Color32::from_rgb(pal.muted_text[0], pal.muted_text[1], pal.muted_text[2]);
        let accent = egui::Color32::from_rgb(pal.accent[0], pal.accent[1], pal.accent[2]);
        let inspected = app.session().inspect();
        let ui_info = app.ui_inspect_json();

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(bg).inner_margin(8.0))
            .show(ui, |ui| {
                if !embedded_chrome {
                    ui.horizontal(|ui| {
                        ui.colored_label(accent, format!("Fogbreak PCB · {}", slice.as_str()));
                        ui.separator();
                        ui.colored_label(
                            muted,
                            format!("rev {}", app.session().revision()),
                        );
                    });
                    ui.separator();
                }

                egui::ScrollArea::vertical().show(ui, |ui| match slice {
                    PanelSlice::Schematic => {
                        ui.colored_label(ink, "Schematic Slice");
                        let sheets = inspected
                            .pointer("/project/sheets")
                            .and_then(Value::as_array)
                            .map(|v| v.len())
                            .unwrap_or(0);
                        let components = inspected
                            .pointer("/project/components")
                            .and_then(Value::as_array);
                        ui.colored_label(
                            muted,
                            format!(
                                "Sheets: {sheets} · Components: {}",
                                components.map(|c| c.len()).unwrap_or(0)
                            ),
                        );
                        ui.add_space(6.0);
                        if let Some(list) = components {
                            for comp in list.iter().take(64) {
                                let label = comp
                                    .get("reference")
                                    .or_else(|| comp.get("value"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("Part");
                                let val = comp
                                    .get("value")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                egui::Frame::NONE
                                    .fill(surface)
                                    .inner_margin(6.0)
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.colored_label(ink, label);
                                            if !val.is_empty() {
                                                ui.colored_label(muted, val);
                                            }
                                        });
                                    });
                                ui.add_space(3.0);
                            }
                        } else {
                            ui.colored_label(muted, "No project loaded yet.");
                        }
                    }
                    PanelSlice::PcbLayout => {
                        ui.colored_label(ink, "PCB Layout Slice");
                        let footprints = inspected
                            .pointer("/project/board/footprints")
                            .and_then(Value::as_array);
                        let nets = inspected
                            .pointer("/project/board/netlist/nets")
                            .and_then(Value::as_array);
                        ui.colored_label(
                            muted,
                            format!(
                                "Footprints: {} · Nets: {}",
                                footprints.map(|f| f.len()).unwrap_or(0),
                                nets.map(|n| n.len()).unwrap_or(0)
                            ),
                        );
                        ui.add_space(6.0);
                        if let Some(list) = footprints {
                            for fp in list.iter().take(64) {
                                let label = fp
                                    .get("reference")
                                    .or_else(|| fp.get("component"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("Footprint");
                                egui::Frame::NONE
                                    .fill(surface)
                                    .inner_margin(6.0)
                                    .show(ui, |ui| {
                                        ui.colored_label(ink, label);
                                    });
                                ui.add_space(3.0);
                            }
                        } else {
                            ui.colored_label(muted, "No board placements yet.");
                        }
                    }
                    PanelSlice::Inspector => {
                        ui.colored_label(ink, "Inspector Slice");
                        ui.add_space(4.0);
                        egui::Frame::NONE
                            .fill(surface)
                            .inner_margin(6.0)
                            .show(ui, |ui| {
                                ui.colored_label(
                                    muted,
                                    format!(
                                        "Workspace: {} · Dirty: {} · Scope: {}",
                                        ui_info
                                            .get("workspace")
                                            .and_then(Value::as_str)
                                            .unwrap_or("Schematic"),
                                        app.is_dirty(),
                                        inspected
                                            .get("scope")
                                            .and_then(Value::as_str)
                                            .unwrap_or("project")
                                    ),
                                );
                                ui.colored_label(
                                    ink,
                                    format!(
                                        "Can Undo: {} · Can Redo: {}",
                                        inspected
                                            .get("can_undo")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false),
                                        inspected
                                            .get("can_redo")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false),
                                    ),
                                );
                            });
                    }
                    PanelSlice::Layers => {
                        ui.colored_label(ink, "Layers Slice");
                        ui.add_space(4.0);
                        if let Some(boards) = inspected.pointer("/project/boards").and_then(Value::as_array) {
                            for board in boards {
                                if let Some(layers) = board.get("layers").and_then(Value::as_array) {
                                    for layer in layers {
                                        let name = layer
                                            .get("name")
                                            .or_else(|| layer.get("id"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("Layer");
                                        egui::Frame::NONE
                                            .fill(surface)
                                            .inner_margin(5.0)
                                            .show(ui, |ui| {
                                                ui.colored_label(ink, name);
                                            });
                                        ui.add_space(2.0);
                                    }
                                }
                            }
                        } else {
                            ui.colored_label(muted, "F.Cu · B.Cu · F.SilkS · B.SilkS · Edge.Cuts");
                        }
                    }
                    _ => {}
                });
            });
    }
}

impl eframe::App for SliceViewportShell {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let mut focused = true;
        if let Ok(mut state) = self.shared.try_borrow_mut() {
            let dpr = ctx.pixels_per_point();
            if let Some(rect) = input.screen_rect {
                state
                    .registry
                    .resize(&self.handle_id, rect.width(), rect.height(), dpr);
            }
            let pressed = input.events.iter().any(|ev| {
                matches!(
                    ev,
                    egui::Event::PointerButton { pressed: true, .. } | egui::Event::Touch { .. }
                )
            });
            if pressed {
                state.registry.focus_viewport(&self.handle_id);
            }
            if let Some(rec) = state.registry.get(&self.handle_id).cloned() {
                if rec.state != MountLifecycleState::Mounted {
                    input.events.clear();
                    return;
                }
                focused = rec.input_map.focused;
                for ev in &mut input.events {
                    match ev {
                        egui::Event::PointerMoved(pos) => {
                            let (mx, my) = rec.input_map.map_pointer(pos.x, pos.y);
                            *pos = egui::pos2(mx, my);
                        }
                        egui::Event::PointerButton { pos, .. } => {
                            let (mx, my) = rec.input_map.map_pointer(pos.x, pos.y);
                            *pos = egui::pos2(mx, my);
                        }
                        _ => {}
                    }
                }
            }
        }
        if focused && let Ok(state) = self.shared.try_borrow()
            && let Ok(mut app) = state.app.try_borrow_mut()
        {
            eframe::App::raw_input_hook(&mut *app, ctx, input);
        }
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let (_, _, mount_state) = self.current_slice_and_chrome();
        if mount_state != MountLifecycleState::Mounted {
            return;
        }
        self.drain_actions(ctx);
        let now = ctx.input(|i| i.time);
        if let Ok(mut state) = self.shared.try_borrow_mut()
            && (now - state.last_logic_time).abs() > 1e-6
        {
            state.last_logic_time = now;
            if let Ok(mut app) = state.app.try_borrow_mut() {
                eframe::App::logic(&mut *app, ctx, frame);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let (slice, embedded_chrome, mount_state) = self.current_slice_and_chrome();
        if mount_state != MountLifecycleState::Mounted {
            return;
        }

        let Ok(mut state) = self.shared.try_borrow_mut() else {
            return;
        };

        let chrome_dark = pcbcraft_chrome::theme::is_dark();
        if self.applied_dark != Some(state.host_ctx.theme.is_dark())
            || state.last_theme != Some(state.host_ctx.theme)
            || state.last_chrome_dark != Some(chrome_dark)
        {
            theme::apply_theme(ui.ctx(), state.host_ctx.theme);
            self.applied_dark = Some(state.host_ctx.theme.is_dark());
            state.last_theme = Some(state.host_ctx.theme);
            state.last_chrome_dark = Some(chrome_dark);
        }

        let current_mode = state.host_ctx.theme;
        let dirty_opt = if let Ok(mut app) = state.app.try_borrow_mut() {
            if slice == PanelSlice::Full {
                app.set_integrated_titlebar(!embedded_chrome);
                eframe::App::ui(&mut *app, ui, frame);
            } else {
                Self::draw_slice_panel(&mut app, ui, slice, embedded_chrome, current_mode);
            }
            Some(app.is_dirty())
        } else {
            None
        };

        if let Some(dirty) = dirty_opt
            && dirty != state.last_dirty
        {
            state.last_dirty = dirty;
            state.host_ctx.dirty = dirty;
            dispatch_host_event("dirty", &json!({ "dirty": dirty }));
        }

        if !state.ready_emitted {
            state.ready_emitted = true;
            dispatch_host_event("ready", &build_ready_detail(&state.host_ctx));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Ok(state) = self.shared.try_borrow()
            && let Ok(mut app) = state.app.try_borrow_mut()
        {
            eframe::App::save(&mut *app, storage);
        }
    }
}

fn build_js_mount_handle(
    handle_id: String,
    panel_slice: PanelSlice,
    embedded_chrome: bool,
    shared: Rc<RefCell<SharedPcbState>>,
) -> Result<JsValue, JsValue> {
    let obj = Object::new();
    let _ = Reflect::set(&obj, &JsValue::from_str("handleId"), &JsValue::from_str(&handle_id));
    let _ = Reflect::set(&obj, &JsValue::from_str("engineId"), &JsValue::from_str(ENGINE_ID));
    let _ = Reflect::set(&obj, &JsValue::from_str("wgpuSetup"), &JsValue::from_str("existing"));
    let _ = Reflect::set(&obj, &JsValue::from_str("requiresCoopCoep"), &JsValue::from_bool(REQUIRES_COOP_COEP));
    let _ = Reflect::set(&obj, &JsValue::from_str("embeddedChrome"), &JsValue::from_bool(embedded_chrome));

    // Live getters for panelSlice and state
    let slice_getter = {
        let shared = Rc::clone(&shared);
        let id = handle_id.clone();
        let fallback = panel_slice;
        Closure::<dyn Fn() -> JsValue>::new(move || {
            let s = shared
                .try_borrow()
                .ok()
                .and_then(|st| st.registry.get(&id).map(|r| r.panel_slice))
                .unwrap_or(fallback);
            JsValue::from_str(s.as_str())
        })
    };
    let slice_desc = Object::new();
    let _ = Reflect::set(&slice_desc, &JsValue::from_str("get"), slice_getter.as_ref());
    let _ = Reflect::set(&slice_desc, &JsValue::from_str("enumerable"), &JsValue::TRUE);
    let _ = Object::define_property(&obj, &JsValue::from_str("panelSlice"), &slice_desc);
    slice_getter.forget();

    let state_getter = {
        let shared = Rc::clone(&shared);
        let id = handle_id.clone();
        Closure::<dyn Fn() -> JsValue>::new(move || {
            let label = shared
                .try_borrow()
                .ok()
                .and_then(|st| st.registry.get(&id).map(|r| r.state))
                .map(|s| match s {
                    MountLifecycleState::Mounted => "mounted",
                    MountLifecycleState::Parked => "parked",
                    MountLifecycleState::Disposed => "disposed",
                })
                .unwrap_or("disposed");
            JsValue::from_str(label)
        })
    };
    let state_desc = Object::new();
    let _ = Reflect::set(&state_desc, &JsValue::from_str("get"), state_getter.as_ref());
    let _ = Reflect::set(&state_desc, &JsValue::from_str("enumerable"), &JsValue::TRUE);
    let _ = Object::define_property(&obj, &JsValue::from_str("state"), &state_desc);
    state_getter.forget();

    // park()
    let park_fn = {
        let shared = Rc::clone(&shared);
        let id = handle_id.clone();
        Closure::<dyn Fn() -> Promise>::new(move || {
            if let Ok(mut st) = shared.try_borrow_mut() {
                st.registry.park(&id);
                if let Some(canvas) = st.canvases.get(&id) {
                    let _ = canvas.set_attribute("data-mount-state", "parked");
                }
            }
            Promise::resolve(&JsValue::UNDEFINED)
        })
    };
    let _ = Reflect::set(&obj, &JsValue::from_str("park"), park_fn.as_ref());
    park_fn.forget();

    // resume(canvas?)
    let resume_fn = {
        let shared = Rc::clone(&shared);
        let id = handle_id.clone();
        Closure::<dyn Fn(JsValue) -> Promise>::new(move |next_canvas: JsValue| {
            if let Ok(mut st) = shared.try_borrow_mut() {
                st.registry.resume(&id);
                if let Ok(canvas_el) = next_canvas.dyn_into::<web_sys::HtmlCanvasElement>() {
                    let _ = canvas_el.set_attribute("data-mount-state", "mounted");
                    st.canvases.insert(id.clone(), canvas_el);
                } else if let Some(canvas) = st.canvases.get(&id) {
                    let _ = canvas.set_attribute("data-mount-state", "mounted");
                }
                if let Some(ctx) = st.contexts.get(&id) {
                    ctx.request_repaint();
                }
            }
            Promise::resolve(&JsValue::UNDEFINED)
        })
    };
    let _ = Reflect::set(&obj, &JsValue::from_str("resume"), resume_fn.as_ref());
    resume_fn.forget();

    // resize(w, h, dpr)
    let resize_fn = {
        let shared = Rc::clone(&shared);
        let id = handle_id.clone();
        Closure::<dyn Fn(f32, f32, JsValue)>::new(move |w: f32, h: f32, dpr_val: JsValue| {
            let dpr = dpr_val
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v as f32)
                .unwrap_or(1.0);
            if let Ok(mut st) = shared.try_borrow_mut() {
                st.registry.resize(&id, w, h, dpr);
                if let Some(canvas) = st.canvases.get(&id)
                    && w.is_finite()
                    && h.is_finite()
                    && w > 0.0
                    && h > 0.0
                {
                    canvas.set_width((w * dpr).round() as u32);
                    canvas.set_height((h * dpr).round() as u32);
                }
                if let Some(ctx) = st.contexts.get(&id) {
                    ctx.request_repaint();
                }
            }
        })
    };
    let _ = Reflect::set(&obj, &JsValue::from_str("resize"), resize_fn.as_ref());
    resize_fn.forget();

    // setPanelSlice(slice)
    let set_slice_fn = {
        let shared = Rc::clone(&shared);
        let id = handle_id.clone();
        Closure::<dyn Fn(String)>::new(move |slice_str: String| {
            let parsed = PanelSlice::parse(&slice_str)
                .map(normalize_pcb_slice)
                .unwrap_or(PanelSlice::Full);
            if let Ok(mut st) = shared.try_borrow_mut() {
                st.registry.set_panel_slice(&id, parsed);
                if let Some(canvas) = st.canvases.get(&id) {
                    let _ = canvas.set_attribute("data-panel-slice", parsed.as_str());
                }
                if let Some(ctx) = st.contexts.get(&id) {
                    ctx.request_repaint();
                }
            }
        })
    };
    let _ = Reflect::set(&obj, &JsValue::from_str("setPanelSlice"), set_slice_fn.as_ref());
    set_slice_fn.forget();

    // execute(cmd, params)
    let exec_fn = {
        let shared = Rc::clone(&shared);
        let id = handle_id.clone();
        Closure::<dyn Fn(String, JsValue) -> Promise>::new(move |cmd: String, params: JsValue| {
            let queue = if let Ok(st) = shared.try_borrow() {
                Rc::clone(&st.queue)
            } else {
                ensure_queue()
            };
            let ctx = slice_ctx(&id);
            enqueue_promise(
                &queue,
                ctx.as_ref(),
                ActionKind::ExecuteCommand {
                    cmd,
                    params: js_to_json(&params),
                },
            )
        })
    };
    let _ = Reflect::set(&obj, &JsValue::from_str("execute"), exec_fn.as_ref());
    exec_fn.forget();

    // rpc(method, params)
    let rpc_fn = {
        let shared = Rc::clone(&shared);
        let id = handle_id.clone();
        Closure::<dyn Fn(String, JsValue) -> Promise>::new(move |method: String, params: JsValue| {
            let p = js_to_json(&params);
            let (slice, viewport_id, queue) = if let Ok(st) = shared.try_borrow() {
                let rec = st.registry.get(&id);
                let sl = rec.map(|r| r.panel_slice).unwrap_or(PanelSlice::Full);
                let vp = rec.map(|r| r.input_map.viewport_id.clone());
                (sl, vp, Rc::clone(&st.queue))
            } else {
                (PanelSlice::Full, None, ensure_queue())
            };
            let ctx = slice_ctx(&id);
            match method.as_str() {
                "commands" | "command.list" => Promise::resolve(&json_to_js(&all_commands_json())),
                "command.describe" => {
                    let cid = p.get("id").and_then(Value::as_str).unwrap_or_default();
                    match describe_command_json(cid) {
                        Ok(v) => Promise::resolve(&json_to_js(&v)),
                        Err(e) => Promise::reject(&js_sys::Error::new(&e)),
                    }
                }
                "io.formats" => Promise::resolve(&json_to_js(&export_formats_json())),
                "slice.get" => Promise::resolve(&json_to_js(&json!({
                    "handleId": id,
                    "panelSlice": slice.as_str(),
                }))),
                "slice.set" => {
                    if let Some(s) = p.get("panelSlice").or_else(|| p.get("slice")).and_then(Value::as_str)
                        && let Some(parsed) = PanelSlice::parse(s).map(normalize_pcb_slice)
                        && let Ok(mut st) = shared.try_borrow_mut()
                    {
                        st.registry.set_panel_slice(&id, parsed);
                        if let Some(c) = st.contexts.get(&id) {
                            c.request_repaint();
                        }
                        return Promise::resolve(&json_to_js(&json!({ "panelSlice": parsed.as_str() })));
                    }
                    Promise::reject(&js_sys::Error::new("invalid panelSlice"))
                }
                "viewport.focus" => {
                    if let Ok(mut st) = shared.try_borrow_mut() {
                        let focused = st.registry.focus_viewport(&id);
                        return Promise::resolve(&json_to_js(&json!({ "focused": focused })));
                    }
                    Promise::resolve(&json_to_js(&json!({ "focused": false })))
                }
                "selection.hitTest" => {
                    let box_query = parse_hit_test_box(&p, slice, viewport_id.as_deref());
                    let eff_slice = box_query.panel_slice.unwrap_or(slice);
                    enqueue_promise(
                        &queue,
                        ctx.as_ref(),
                        ActionKind::HitTest {
                            box_query,
                            slice: eff_slice,
                        },
                    )
                }
                "beforeStop.readbackReceipt" => {
                    let verb = p.get("verb").and_then(Value::as_str).unwrap_or("batch").to_owned();
                    enqueue_promise(
                        &queue,
                        ctx.as_ref(),
                        ActionKind::ReadbackReceipt { verb, slice },
                    )
                }
                _ => enqueue_promise(&queue, ctx.as_ref(), ActionKind::ExecuteRaw { method, params: p }),
            }
        })
    };
    let _ = Reflect::set(&obj, &JsValue::from_str("rpc"), rpc_fn.as_ref());
    rpc_fn.forget();

    // hitTest(params) convenience method
    let hit_fn = {
        let shared = Rc::clone(&shared);
        let id = handle_id.clone();
        Closure::<dyn Fn(JsValue) -> Promise>::new(move |params: JsValue| {
            let p = js_to_json(&params);
            let (slice, viewport_id, queue) = if let Ok(st) = shared.try_borrow() {
                let rec = st.registry.get(&id);
                let sl = rec.map(|r| r.panel_slice).unwrap_or(PanelSlice::Full);
                let vp = rec.map(|r| r.input_map.viewport_id.clone());
                (sl, vp, Rc::clone(&st.queue))
            } else {
                (PanelSlice::Full, None, ensure_queue())
            };
            let box_query = parse_hit_test_box(&p, slice, viewport_id.as_deref());
            let eff_slice = box_query.panel_slice.unwrap_or(slice);
            let ctx = slice_ctx(&id);
            enqueue_promise(
                &queue,
                ctx.as_ref(),
                ActionKind::HitTest {
                    box_query,
                    slice: eff_slice,
                },
            )
        })
    };
    let _ = Reflect::set(&obj, &JsValue::from_str("hitTest"), hit_fn.as_ref());
    hit_fn.forget();

    // readbackReceipt(verb) convenience method
    let rb_fn = {
        let shared = Rc::clone(&shared);
        let id = handle_id.clone();
        Closure::<dyn Fn(JsValue) -> Promise>::new(move |verb_val: JsValue| {
            let verb = verb_val.as_string().unwrap_or_else(|| "batch".to_owned());
            let (slice, queue) = if let Ok(st) = shared.try_borrow() {
                let sl = st
                    .registry
                    .get(&id)
                    .map(|r| r.panel_slice)
                    .unwrap_or(PanelSlice::Full);
                (sl, Rc::clone(&st.queue))
            } else {
                (PanelSlice::Full, ensure_queue())
            };
            let ctx = slice_ctx(&id);
            enqueue_promise(
                &queue,
                ctx.as_ref(),
                ActionKind::ReadbackReceipt { verb, slice },
            )
        })
    };
    let _ = Reflect::set(&obj, &JsValue::from_str("readbackReceipt"), rb_fn.as_ref());
    rb_fn.forget();

    // dispose()
    let dispose_fn = {
        let shared = Rc::clone(&shared);
        let id = handle_id;
        Closure::<dyn Fn() -> Promise>::new(move || {
            if let Ok(mut st) = shared.try_borrow_mut() {
                st.registry.dispose(&id);
                if let Some(canvas) = st.canvases.remove(&id) {
                    let _ = canvas.set_attribute("data-mount-state", "disposed");
                }
                st.contexts.remove(&id);
                if let Some(runner) = st.runners.remove(&id) {
                    runner.destroy();
                }
            }
            Promise::resolve(&JsValue::UNDEFINED)
        })
    };
    let _ = Reflect::set(&obj, &JsValue::from_str("dispose"), dispose_fn.as_ref());
    dispose_fn.forget();

    Ok(obj.into())
}

pub fn mount_canvas(canvas: web_sys::HtmlCanvasElement, opts: JsValue) -> Promise {
    wasm_bindgen_futures::future_to_promise(async move {
        eframe::WebLogger::init(log::LevelFilter::Info).ok();
        let opts_json = js_to_json(&opts);
        if let Some(setup_mode) = opts_json
            .get("wgpuSetup")
            .or_else(|| opts_json.get("wgpu_setup"))
            .and_then(Value::as_str)
            && setup_mode != "existing"
            && setup_mode != "auto"
        {
            return Err(JsValue::from_str(&format!(
                "Enforced WgpuSetup::Existing only; unsupported wgpuSetup={setup_mode}"
            )));
        }

        let mut mount_opts = MountOptions::from_json(&opts_json);
        if mount_opts.engine_id.is_empty() {
            mount_opts.engine_id = ENGINE_ID.to_owned();
        }
        mount_opts.panel_slice = normalize_pcb_slice(mount_opts.panel_slice);

        let wgpu_setup = ensure_shared_wgpu_setup(&canvas)
            .await
            .map_err(|e| JsValue::from_str(&e))?;

        let mut web_options = eframe::WebOptions::default();
        web_options.wgpu_options.wgpu_setup = wgpu_setup;

        let initial_mode = if opts_json.get("dark").is_some() || opts_json.get("theme").is_some() {
            if mount_opts.dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        } else {
            theme::initial_theme_mode()
        };
        theme::sync_dom_theme(initial_mode);

        let record = if let Some(shared) = SHARED_STATE.with(|s| s.borrow().clone()) {
            let mut st = shared
                .try_borrow_mut()
                .map_err(|_| JsValue::from_str("shared pcb state busy"))?;
            st.registry.mount(&mount_opts)
        } else {
            PENDING_MOUNT_REGISTRY.with(|reg| reg.borrow_mut().mount(&mount_opts))
        };

        let handle_id = record.handle_id.clone();
        let panel_slice = record.panel_slice;
        let embedded_chrome = record.embedded_chrome;
        let _ = canvas.set_attribute("data-host", "page");
        let _ = canvas.set_attribute("data-engine", ENGINE_ID);
        let _ = canvas.set_attribute("data-panel-slice", panel_slice.as_str());
        let _ = canvas.set_attribute("data-wgpu-setup", "existing");
        let _ = canvas.set_attribute("data-requires-coop-coep", "false");
        let _ = canvas.set_attribute(
            "data-embedded-chrome",
            if embedded_chrome { "true" } else { "false" },
        );
        let _ = canvas.set_attribute("data-mount-handle", &handle_id);
        let _ = canvas.set_attribute("data-mount-state", "mounted");

        let queue = ensure_queue();
        let runner = eframe::WebRunner::new();
        let created_shared: Rc<RefCell<Option<Rc<RefCell<SharedPcbState>>>>> =
            Rc::new(RefCell::new(None));
        let created_ref = Rc::clone(&created_shared);
        let runner_for_state = runner.clone();
        let canvas_for_state = canvas.clone();
        let hid_for_creator = handle_id.clone();

        runner
            .start(
                canvas,
                web_options,
                Box::new(move |cc| {
                    theme::apply_theme(&cc.egui_ctx, initial_mode);
                    let shared = if let Some(existing) = SHARED_STATE.with(|s| s.borrow().clone()) {
                        if let Ok(mut st) = existing.try_borrow_mut() {
                            st.contexts.insert(hid_for_creator.clone(), cc.egui_ctx.clone());
                            st.canvases.insert(hid_for_creator.clone(), canvas_for_state.clone());
                            st.runners.insert(hid_for_creator.clone(), runner_for_state.clone());
                            if !st.rpc_installed {
                                install_host_rpc(Rc::clone(&st.queue), cc.egui_ctx.clone());
                                st.rpc_installed = true;
                            }
                        }
                        existing
                    } else {
                        let mut app = PcbApp::new(cc);
                        app.set_host_theme(initial_mode.is_dark());
                        app.set_integrated_titlebar(!embedded_chrome);
                        let dirty = app.is_dirty();
                        let app_rc = Rc::new(RefCell::new(app));
                        install_host_rpc(Rc::clone(&queue), cc.egui_ctx.clone());

                        let mut registry = PENDING_MOUNT_REGISTRY.with(|r| std::mem::take(&mut *r.borrow_mut()));
                        if registry.get(&hid_for_creator).is_none() {
                            let _ = registry.mount(&mount_opts);
                        }
                        let mut runners = HashMap::new();
                        runners.insert(hid_for_creator.clone(), runner_for_state.clone());
                        let mut contexts = HashMap::new();
                        contexts.insert(hid_for_creator.clone(), cc.egui_ctx.clone());
                        let mut canvases = HashMap::new();
                        canvases.insert(hid_for_creator.clone(), canvas_for_state.clone());

                        let state = Rc::new(RefCell::new(SharedPcbState {
                            app: app_rc,
                            registry,
                            queue: Rc::clone(&queue),
                            host_ctx: HostContext {
                                app_title: "Fogbreak PCB".to_owned(),
                                theme: initial_mode,
                                dirty,
                            },
                            embedded_chrome: if embedded_chrome {
                                EmbeddedChrome::embedded()
                            } else {
                                EmbeddedChrome::standalone()
                            },
                            runners,
                            contexts,
                            canvases,
                            pending_shots: Vec::new(),
                            last_chrome_dark: None,
                            last_theme: None,
                            ready_emitted: false,
                            last_dirty: dirty,
                            last_logic_time: -1.0,
                            rpc_installed: true,
                        }));
                        SHARED_STATE.with(|s| {
                            *s.borrow_mut() = Some(Rc::clone(&state));
                        });
                        state
                    };

                    *created_ref.borrow_mut() = Some(Rc::clone(&shared));
                    Ok(Box::new(SliceViewportShell {
                        handle_id: hid_for_creator.clone(),
                        shared,
                        applied_dark: None,
                    }))
                }),
            )
            .await?;

        let shared_state = created_shared
            .borrow()
            .clone()
            .or_else(|| SHARED_STATE.with(|s| s.borrow().clone()))
            .ok_or_else(|| JsValue::from_str("shared pcb state failed to initialize"))?;

        build_js_mount_handle(handle_id, panel_slice, embedded_chrome, shared_state)
    })
}

pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    wasm_bindgen_futures::spawn_local(async {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let auto_canvas = document
            .query_selector("canvas[data-auto-mount=\"true\"]")
            .ok()
            .flatten()
            .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok());
        if let Some(canvas) = auto_canvas {
            let opts = json_to_js(&json!({
                "engineId": ENGINE_ID,
                "panelSlice": "full",
                "embeddedChrome": false,
                "wgpuSetup": "existing"
            }));
            let _ = wasm_bindgen_futures::JsFuture::from(mount_canvas(canvas, opts)).await;
        }
    });
}
