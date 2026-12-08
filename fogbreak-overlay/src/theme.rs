use eframe::egui;
use fogbreak_craft_theme::{
    CARMEL_STONE_HEX, FONT_FAMILY_MONO, FONT_FAMILY_SANS, MIN_FONT_SIZE_PX, MONTEREY_SHALE_HEX,
    ThemePalette, clamp_font_size, palette,
};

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

    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    pub fn palette(self) -> ThemePalette {
        palette(self.is_dark())
    }
}

fn color32(rgb: [u8; 3]) -> egui::Color32 {
    egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2])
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
            let bg_hex = if mode.is_dark() {
                MONTEREY_SHALE_HEX
            } else {
                CARMEL_STONE_HEX
            };
            let _ = root.set_attribute("data-craft-bg", bg_hex);
            let _ = root.set_attribute("data-craft-font-sans", FONT_FAMILY_SANS);
            let _ = root.set_attribute("data-craft-font-mono", FONT_FAMILY_MONO);
        }
        if let Ok(Some(storage)) = win.local_storage() {
            let _ = storage.set_item("fogbreak:theme", mode.as_str());
        }
    }
}

pub fn apply_typography(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        for font_id in style.text_styles.values_mut() {
            font_id.size = clamp_font_size(font_id.size);
        }
        style
            .text_styles
            .entry(egui::TextStyle::Small)
            .and_modify(|f| f.size = clamp_font_size(f.size))
            .or_insert_with(|| egui::FontId::proportional(MIN_FONT_SIZE_PX));
        style
            .text_styles
            .entry(egui::TextStyle::Body)
            .and_modify(|f| f.size = clamp_font_size(f.size))
            .or_insert_with(|| egui::FontId::proportional(clamp_font_size(13.0)));
        style
            .text_styles
            .entry(egui::TextStyle::Button)
            .and_modify(|f| f.size = clamp_font_size(f.size))
            .or_insert_with(|| egui::FontId::proportional(clamp_font_size(13.0)));
        style
            .text_styles
            .entry(egui::TextStyle::Monospace)
            .and_modify(|f| f.size = clamp_font_size(f.size))
            .or_insert_with(|| egui::FontId::monospace(clamp_font_size(12.5)));
    });
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let dark = mode.is_dark();
    pcbcraft_chrome::theme::apply(ctx, dark);

    let pal = mode.palette();
    let bg = color32(pal.background);
    let surface = color32(pal.surface);
    let border = color32(pal.border);
    let ink = color32(pal.text);
    let muted = color32(pal.muted_text);
    let accent = color32(pal.accent);
    let hover = if dark {
        egui::Color32::from_rgb(0x24, 0x34, 0x47)
    } else {
        egui::Color32::from_rgb(0xDC, 0xE8, 0xF1)
    };
    let accent_soft = if dark {
        egui::Color32::from_rgb(0x12, 0x3A, 0x47)
    } else {
        egui::Color32::from_rgb(0xD3, 0xEC, 0xF2)
    };

    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|style| {
        let mut visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        visuals.dark_mode = dark;
        visuals.panel_fill = surface;
        visuals.window_fill = surface;
        visuals.extreme_bg_color = bg;
        visuals.faint_bg_color = surface;
        visuals.override_text_color = Some(ink);
        visuals.window_stroke = egui::Stroke::new(1.0, border);
        visuals.selection.bg_fill = accent_soft;
        visuals.selection.stroke = egui::Stroke::new(1.0, accent);
        visuals.hyperlink_color = accent;
        visuals.widgets.noninteractive.fg_stroke.color = muted;
        visuals.widgets.active.bg_fill = accent;
        visuals.widgets.hovered.weak_bg_fill = hover;
        visuals.widgets.hovered.bg_fill = hover;
        visuals.widgets.inactive.weak_bg_fill = surface;
        visuals.widgets.inactive.bg_fill = surface;
        style.visuals = visuals;
    });
    apply_typography(ctx);
}
