use eframe::egui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "light" | "day" => Some(Self::Light),
            "dark" | "night" => Some(Self::Dark),
            _ => None,
        }
    }
}

pub fn initial_theme_mode() -> ThemeMode {
    if let Some(win) = web_sys::window() {
        if let Ok(search) = win.location().search() {
            for part in search.trim_start_matches('?').split('&') {
                if let Some(val) = part.strip_prefix("theme=")
                    && let Some(mode) = ThemeMode::from_str_opt(val)
                {
                    return mode;
                }
            }
        }
        if let Ok(Some(storage)) = win.local_storage()
            && let Ok(Some(val)) = storage.get_item("fogbreak:theme")
            && let Some(mode) = ThemeMode::from_str_opt(&val)
        {
            return mode;
        }
    }
    ThemeMode::Dark
}

pub fn sync_dom_theme(mode: ThemeMode) {
    if let Some(win) = web_sys::window() {
        if let Some(doc) = win.document()
            && let Some(root) = doc.document_element()
        {
            let _ = root.set_attribute("data-theme", mode.as_str());
        }
        if let Ok(Some(storage)) = win.local_storage() {
            let _ = storage.set_item("fogbreak:theme", mode.as_str());
        }
    }
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let dark = matches!(mode, ThemeMode::Dark);
    let bg = if dark {
        egui::Color32::from_rgb(0x11, 0x18, 0x21)
    } else {
        egui::Color32::from_rgb(0xF7, 0xFA, 0xFC)
    };
    let panel = if dark {
        egui::Color32::from_rgb(0x17, 0x20, 0x2B)
    } else {
        egui::Color32::from_rgb(0xEF, 0xF5, 0xF9)
    };
    let header = if dark {
        egui::Color32::from_rgb(0x1C, 0x27, 0x35)
    } else {
        egui::Color32::from_rgb(0xE6, 0xEF, 0xF5)
    };
    let hover = if dark {
        egui::Color32::from_rgb(0x24, 0x34, 0x47)
    } else {
        egui::Color32::from_rgb(0xDC, 0xE8, 0xF1)
    };
    let border = if dark {
        egui::Color32::from_rgb(0x27, 0x35, 0x45)
    } else {
        egui::Color32::from_rgb(0xCB, 0xD8, 0xE4)
    };
    let ink = if dark {
        egui::Color32::from_rgb(0xF7, 0xFA, 0xFC)
    } else {
        egui::Color32::from_rgb(0x11, 0x18, 0x21)
    };
    let accent = egui::Color32::from_rgb(0x08, 0x7F, 0x9C);
    let accent_soft = if dark {
        egui::Color32::from_rgb(0x12, 0x3A, 0x47)
    } else {
        egui::Color32::from_rgb(0xD3, 0xEC, 0xF2)
    };

    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|style| {
        let mut visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        visuals.dark_mode = dark;
        visuals.panel_fill = panel;
        visuals.window_fill = panel;
        visuals.extreme_bg_color = bg;
        visuals.faint_bg_color = header;
        visuals.override_text_color = Some(ink);
        visuals.window_stroke = egui::Stroke::new(1.0, border);
        visuals.selection.bg_fill = accent_soft;
        visuals.selection.stroke = egui::Stroke::new(1.0, accent);
        visuals.hyperlink_color = accent;
        visuals.widgets.active.bg_fill = accent;
        visuals.widgets.hovered.weak_bg_fill = hover;
        visuals.widgets.hovered.bg_fill = hover;
        visuals.widgets.inactive.weak_bg_fill = header;
        visuals.widgets.inactive.bg_fill = header;
        style.visuals = visuals;
    });
}
