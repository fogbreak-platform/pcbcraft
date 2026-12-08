#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]

#[cfg(target_arch = "wasm32")]
mod host_bridge;
#[cfg(target_arch = "wasm32")]
mod slice_runtime;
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
    slice_runtime::start();
}

/// Mounts the shared `PcbApp` canvas or a `SliceApp` panel slice onto the caller-provided `<canvas>`.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn mount_canvas(
    canvas: web_sys::HtmlCanvasElement,
    opts: wasm_bindgen::JsValue,
) -> js_sys::Promise {
    slice_runtime::mount_canvas(canvas, opts)
}

/// Forward completed-zone counts while calculation stays in the isolated worker.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn fogbreak_pcb_fill_worker(request: &str, progress: &js_sys::Function) -> String {
    pcbcraft_engine::board::fill::worker::execute_reporting(request, &mut |completed| {
        let _ = progress.call1(
            &wasm_bindgen::JsValue::NULL,
            &wasm_bindgen::JsValue::from(completed as u32),
        );
    })
}
