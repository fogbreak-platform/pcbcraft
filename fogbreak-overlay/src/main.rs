#![forbid(unsafe_code)]

#[cfg(target_arch = "wasm32")]
mod host_bridge;
#[cfg(target_arch = "wasm32")]
mod theme;

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("fogbreak-pcb only runs on wasm32-unknown-unknown");
}

#[cfg(target_arch = "wasm32")]
fn main() {
    if web_sys::window().is_none() {
        return;
    }
    web_app::start();
}

/// Forward completed-zone counts while calculation stays in the isolated worker.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn fogbreak_pcb_fill_worker(request: &str, progress: &js_sys::Function) -> String {
    pcbcraft_engine::board::fill::worker::execute_reporting(request, &mut |completed| {
        let _ = progress.call1(&wasm_bindgen::JsValue::NULL, &wasm_bindgen::JsValue::from(completed as u32));
    })
}

#[cfg(target_arch = "wasm32")]
mod web_app {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use eframe::egui;
    use pcbcraft_app::PcbApp;
    use pcbcraft_engine::persistence::decode_packed;
    use serde_json::{Value, json};
    use wasm_bindgen::JsCast as _;

    use crate::host_bridge::{
        ActionKind, ActionQueue, HostContext, build_ready_detail, decode_open_payload, dispatch_host_event,
        encode_b64, install_host_rpc, reject_err, resolve_ok,
    };
    use crate::theme::{self, ThemeMode};

    const CANVAS_ID: &str = "fogbreak_canvas";

    struct PendingScreenshot {
        rx: std::sync::mpsc::Receiver<egui::ColorImage>,
        resolve: js_sys::Function,
        reject: js_sys::Function,
    }

    struct FogbreakPcbOverlay {
        app: PcbApp,
        queue: ActionQueue,
        host_ctx: HostContext,
        pending_shots: Vec<PendingScreenshot>,
        last_chrome_dark: Option<bool>,
        last_theme: Option<ThemeMode>,
        ready_emitted: bool,
        last_dirty: bool,
    }

    impl FogbreakPcbOverlay {
        fn new(cc: &eframe::CreationContext<'_>) -> Self {
            let mode = theme::initial_theme_mode();
            theme::sync_dom_theme(mode);

            let mut app = PcbApp::new(cc);
            app.set_host_theme(matches!(mode, ThemeMode::Dark));

            let queue: ActionQueue = Rc::new(RefCell::new(VecDeque::new()));
            install_host_rpc(Rc::clone(&queue), cc.egui_ctx.clone());

            let dirty = app.is_dirty();
            let host_ctx = HostContext {
                app_title: "Fogbreak PCB".to_owned(),
                theme: mode,
                dirty,
            };

            Self {
                app,
                queue,
                host_ctx,
                pending_shots: Vec::new(),
                last_chrome_dark: None,
                last_theme: None,
                ready_emitted: false,
                last_dirty: dirty,
            }
        }

        fn apply_theme_mode(&mut self, ctx: &egui::Context, mode: ThemeMode) {
            self.host_ctx.theme = mode;
            self.app.set_host_theme(matches!(mode, ThemeMode::Dark));
            self.last_theme = None;
            self.last_chrome_dark = None;
            theme::sync_dom_theme(mode);
            theme::apply_theme(ctx, mode);
            dispatch_host_event("theme", &json!({ "theme": mode.as_str() }));
            ctx.request_repaint();
        }

        fn handle_open(&mut self, bytes: Vec<u8>, resolve: &js_sys::Function, reject: &js_sys::Function) {
            match self.app.open_host_bytes(&bytes) {
                Ok(out) => {
                    dispatch_host_event("open", &out);
                    resolve_ok(resolve, &out);
                }
                Err(err) => {
                    // Preserve clear error diagnostics without partial mutation.
                    let _ = decode_packed(&bytes);
                    reject_err(reject, &err);
                }
            }
        }

        fn handle_export(&self, format: &str, params: &Value, resolve: &js_sys::Function, reject: &js_sys::Function) {
            match self.app.export_host_bytes(format, params) {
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

        fn drain_actions(&mut self, ctx: &egui::Context) {
            let actions: Vec<_> = self.queue.borrow_mut().drain(..).collect();
            for action in actions {
                match action.kind {
                    ActionKind::ExecuteCommand { cmd, params } => {
                        match self.app.execute_host_command(&cmd, &params) {
                            Ok(val) => resolve_ok(&action.resolve, &val),
                            Err(e) => reject_err(&action.reject, &e),
                        }
                    }
                    ActionKind::ExecuteRaw { method, params } => match method.as_str() {
                        "doc.inspect" | "session.inspect" => {
                            resolve_ok(&action.resolve, &self.app.session().inspect());
                        }
                        "ui.inspect" => {
                            resolve_ok(&action.resolve, &self.app.ui_inspect_json());
                        }
                        "theme.set" => {
                            let mode_str = params.get("theme").or_else(|| params.get("mode")).and_then(Value::as_str).unwrap_or("dark");
                            match ThemeMode::from_str_opt(mode_str) {
                                Some(mode) => {
                                    self.apply_theme_mode(ctx, mode);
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
                                .map(wasm_bindgen::JsValue::from_str)
                                .map(|v| decode_open_payload(&v));
                            match bytes {
                                Some(Ok(raw)) => self.handle_open(raw, &action.resolve, &action.reject),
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
                            self.handle_export(&format, &params, &action.resolve, &action.reject);
                        }
                        "screenshot" | "ui.screenshot" => {
                            self.request_screenshot(ctx, action.resolve, action.reject);
                        }
                        "command.run" | "execute" => {
                            let id = params.get("id").or_else(|| params.get("command")).and_then(Value::as_str).unwrap_or_default();
                            let p = params.get("params").cloned().unwrap_or_else(|| json!({}));
                            match self.app.execute_host_command(id, &p) {
                                Ok(val) => resolve_ok(&action.resolve, &val),
                                Err(e) => reject_err(&action.reject, &e),
                            }
                        }
                        _ => match self.app.execute_host_command(&method, &params) {
                            Ok(val) => resolve_ok(&action.resolve, &val),
                            Err(e) => reject_err(&action.reject, &e),
                        },
                    },
                    ActionKind::OpenDocument { bytes } => {
                        self.handle_open(bytes, &action.resolve, &action.reject);
                    }
                    ActionKind::ExportDocument { format, params } => {
                        self.handle_export(&format, &params, &action.resolve, &action.reject);
                    }
                    ActionKind::Screenshot => {
                        self.request_screenshot(ctx, action.resolve, action.reject);
                    }
                    ActionKind::SetTheme { mode } => {
                        self.apply_theme_mode(ctx, mode);
                        resolve_ok(&action.resolve, &json!({ "theme": mode.as_str() }));
                    }
                    ActionKind::InspectDoc => {
                        resolve_ok(&action.resolve, &self.app.session().inspect());
                    }
                    ActionKind::InspectUi => {
                        resolve_ok(&action.resolve, &self.app.ui_inspect_json());
                    }
                }
            }
        }

        fn request_screenshot(&mut self, ctx: &egui::Context, resolve: js_sys::Function, reject: js_sys::Function) {
            let (tx, rx) = std::sync::mpsc::channel();
            let repaint = ctx.clone();
            let cb = egui::ScreenshotCallback::new(move |img| {
                let _ = tx.send((*img).clone());
                repaint.request_repaint();
            });
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
            ctx.request_repaint();
            self.pending_shots.push(PendingScreenshot { rx, resolve, reject });
        }

        fn flush_screenshots(&mut self) {
            let mut remaining = Vec::with_capacity(self.pending_shots.len());
            for shot in self.pending_shots.drain(..) {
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
            self.pending_shots = remaining;
        }
    }

    impl eframe::App for FogbreakPcbOverlay {
        fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
            eframe::App::raw_input_hook(&mut self.app, ctx, input);
        }

        fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
            self.drain_actions(ctx);
            eframe::App::logic(&mut self.app, ctx, frame);
            self.flush_screenshots();
        }

        fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
            eframe::App::ui(&mut self.app, ui, frame);

            let chrome_dark = pcbcraft_chrome::theme::is_dark();
            if self.last_theme != Some(self.host_ctx.theme) || self.last_chrome_dark != Some(chrome_dark) {
                theme::apply_theme(ui.ctx(), self.host_ctx.theme);
                self.last_theme = Some(self.host_ctx.theme);
                self.last_chrome_dark = Some(chrome_dark);
            }

            let dirty = self.app.is_dirty();
            if dirty != self.last_dirty {
                self.last_dirty = dirty;
                self.host_ctx.dirty = dirty;
                dispatch_host_event("dirty", &json!({ "dirty": dirty }));
            }

            if !self.ready_emitted {
                self.ready_emitted = true;
                dispatch_host_event("ready", &build_ready_detail(&self.host_ctx));
            }
        }

        fn save(&mut self, storage: &mut dyn eframe::Storage) {
            eframe::App::save(&mut self.app, storage);
        }
    }

    pub fn start() {
        eframe::WebLogger::init(log::LevelFilter::Info).ok();
        wasm_bindgen_futures::spawn_local(async {
            let Some(document) = web_sys::window().and_then(|w| w.document()) else {
                log::error!("no document");
                return;
            };
            let Some(canvas) = document
                .query_selector("canvas[data-host=\"page\"][data-engine=\"fogbreak-pcb\"]")
                .ok()
                .flatten()
                .or_else(|| document.get_element_by_id(CANVAS_ID))
                .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            else {
                let message = format!("missing <canvas id=\"{CANVAS_ID}\">");
                log::error!("{message}");
                dispatch_host_event("failed", &json!({ "message": message }));
                return;
            };
            let started = eframe::WebRunner::new()
                .start(
                    canvas,
                    eframe::WebOptions::default(),
                    Box::new(|cc| Ok(Box::new(FogbreakPcbOverlay::new(cc)))),
                )
                .await;
            if let Err(error) = started {
                let message = error
                    .as_string()
                    .unwrap_or_else(|| format!("Fogbreak PCB could not start ({error:?})"));
                log::error!("{message}");
                dispatch_host_event("failed", &json!({ "message": message }));
            }
        });
    }
}
