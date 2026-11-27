//! PCBCraft's window chrome in the Craft family style: theme, fonts, menus, bars, dialogs.
//!
//! This crate adapts the pinned shared Craft UI crates to PCBcraft. The shared look and kit
//! supply fonts, interface weights and menu rows. The app gets its colours and sizes from
//! [`Tokens`] and its menus and dialogs from here. The app owns document and window state.
//!
//! The theme values, font setup and menu rows are adapted from SolidCraft (see `ATTRIBUTION.md`).

pub mod arrangements;
pub mod assistant;
pub mod authoring;
pub mod automation;
pub mod board;
pub mod canvas_text;
pub mod canvas_warning;
pub mod catalog;
pub mod controls;
pub mod cursor;
pub mod editor;
pub mod empty_state;
pub mod fonts;
pub mod grid;
pub mod home;
pub mod i18n;
pub mod library_sources;
pub mod library_workspace;
pub mod menu;
pub mod net_label;
pub mod paper;
pub mod part_form;
pub mod pcb_update;
#[cfg(not(target_arch = "wasm32"))]
pub mod preview;
pub mod properties;
#[cfg(not(target_arch = "wasm32"))]
pub mod render_workspace;
mod ribbon_icons;
pub mod rule_form;
pub mod selection;
pub mod selection_filters;
pub mod settings;
pub mod shell;
pub mod theme;
mod titlebar;
pub mod units;
pub mod workspace;

pub use menu::MenuItem;
pub use theme::Tokens;

pub mod board_setup;

fn install_fogbreak_glyphs() {
    use solidcraft_ui_kit::icons::glyphs::Glyphs;
    use solidcraft_ui_kit::window_chrome::Caption;

    fn transport(p: &egui::Painter, c: egui::Pos2, what: &str, col: egui::Color32) {
        let s = egui::Stroke::new(1.5, col);
        match what {
            "first" => {
                p.line_segment([egui::pos2(c.x - 4.0, c.y - 4.0), egui::pos2(c.x - 4.0, c.y + 4.0)], s);
                p.add(egui::Shape::convex_polygon(
                    vec![egui::pos2(c.x + 4.0, c.y - 4.0), egui::pos2(c.x - 2.0, c.y), egui::pos2(c.x + 4.0, c.y + 4.0)],
                    col,
                    egui::Stroke::NONE,
                ));
            }
            "back" => {
                p.add(egui::Shape::convex_polygon(
                    vec![egui::pos2(c.x + 3.0, c.y - 4.0), egui::pos2(c.x - 3.0, c.y), egui::pos2(c.x + 3.0, c.y + 4.0)],
                    col,
                    egui::Stroke::NONE,
                ));
            }
            "forward" => {
                p.add(egui::Shape::convex_polygon(
                    vec![egui::pos2(c.x - 3.0, c.y - 4.0), egui::pos2(c.x + 3.0, c.y), egui::pos2(c.x - 3.0, c.y + 4.0)],
                    col,
                    egui::Stroke::NONE,
                ));
            }
            "play" => {
                p.add(egui::Shape::convex_polygon(
                    vec![egui::pos2(c.x - 3.0, c.y - 4.5), egui::pos2(c.x + 4.0, c.y), egui::pos2(c.x - 3.0, c.y + 4.5)],
                    col,
                    egui::Stroke::NONE,
                ));
            }
            "pause" => {
                p.line_segment([egui::pos2(c.x - 2.0, c.y - 4.0), egui::pos2(c.x - 2.0, c.y + 4.0)], s);
                p.line_segment([egui::pos2(c.x + 2.0, c.y - 4.0), egui::pos2(c.x + 2.0, c.y + 4.0)], s);
            }
            _ => {
                p.line_segment([egui::pos2(c.x + 4.0, c.y - 4.0), egui::pos2(c.x + 4.0, c.y + 4.0)], s);
                p.add(egui::Shape::convex_polygon(
                    vec![egui::pos2(c.x - 4.0, c.y - 4.0), egui::pos2(c.x + 2.0, c.y), egui::pos2(c.x - 4.0, c.y + 4.0)],
                    col,
                    egui::Stroke::NONE,
                ));
            }
        }
    }

    fn caption(ui: &egui::Ui, cap: Caption, maximized: bool, at: egui::Pos2, s: egui::Stroke) {
        let p = ui.painter();
        match cap {
            Caption::Minimize => p.line_segment([egui::pos2(at.x - 5.0, at.y), egui::pos2(at.x + 5.0, at.y)], s),
            Caption::Maximize => {
                let side = if maximized { 8.0 } else { 10.0 };
                p.rect_stroke(egui::Rect::from_center_size(at, egui::vec2(side, side)), 0.0, s, egui::StrokeKind::Inside);
            }
            Caption::Close => {
                p.line_segment([egui::pos2(at.x - 4.5, at.y - 4.5), egui::pos2(at.x + 4.5, at.y + 4.5)], s);
                p.line_segment([egui::pos2(at.x + 4.5, at.y - 4.5), egui::pos2(at.x - 4.5, at.y + 4.5)], s);
            }
        }
    }

    fn badge(p: &egui::Painter, r: egui::Rect, _name: &str, c: egui::Color32) {
        p.circle_stroke(r.center(), r.width().min(r.height()) * 0.35, egui::Stroke::new(1.25, c));
    }

    fn pin(p: &egui::Painter, r: egui::Rect, on: bool, col: egui::Color32) {
        let c = r.center();
        if on {
            p.circle_filled(c, 3.0, col);
        } else {
            p.circle_stroke(c, 3.0, egui::Stroke::new(1.25, col));
        }
    }

    fn cross(p: &egui::Painter, r: egui::Rect, s: egui::Stroke) {
        let c = r.center();
        let d = (r.width().min(r.height()) * 0.32).max(3.0);
        p.line_segment([egui::pos2(c.x - d, c.y - d), egui::pos2(c.x + d, c.y + d)], s);
        p.line_segment([egui::pos2(c.x + d, c.y - d), egui::pos2(c.x - d, c.y + d)], s);
    }

    fn breadcrumb(p: &egui::Painter, c: egui::Pos2, col: egui::Color32) {
        let s = egui::Stroke::new(1.25, col);
        p.line_segment([egui::pos2(c.x - 2.0, c.y - 3.5), egui::pos2(c.x + 2.0, c.y)], s);
        p.line_segment([egui::pos2(c.x + 2.0, c.y), egui::pos2(c.x - 2.0, c.y + 3.5)], s);
    }

    fn axis_tip(
        p: &egui::Painter,
        c: egui::Pos2,
        name: &str,
        dir: [f64; 3],
        at: egui::Pos2,
        depth: f64,
        hovered: bool,
        tokens: solidcraft_theme::Tokens,
        scale: f32,
    ) {
        solidcraft_look::compass::axis_tip_scaled(
            p,
            c,
            name,
            egui::vec3(dir[0] as f32, dir[1] as f32, dir[2] as f32),
            at,
            depth,
            hovered,
            tokens,
            scale,
        );
    }

    fn brand_mark(p: &egui::Painter, c: egui::Pos2, _height: f32, _ink: egui::Color32) {
        solidcraft_look::glyphs::brand_mark(p, c);
    }

    static GLYPHS: Glyphs = Glyphs {
        transport,
        caption,
        badge,
        pin,
        cross,
        breadcrumb,
        axis_tip,
        axis_radius: 9.5,
        pointer: solidcraft_look::pointer::paint,
        brand_mark,
    };

    solidcraft_ui_kit::icons::glyphs::install(&GLYPHS);
}

/// Install the shared icon set and Fogbreak PCB's interface fonts before drawing the application.
pub fn install(ctx: &egui::Context) {
    install_text();
    ribbon_icons::install();
    install_fogbreak_glyphs();
    solidcraft_ui_kit::theme_files::install_builtin(solidcraft_look::themes::BUILTIN);
    fonts::install(ctx);
}

/// Clear the toolkit's per-frame widget geometry before drawing the app and its detached views.
pub fn begin_frame() {
    solidcraft_ui_registry::clear_handles();
}

/// The kit resolves its generic labels through a host-installed catalog, including
/// text-edit context menus. Keep electronics/application copy owned by PCBcraft.
pub(crate) fn install_text() {
    static ENGLISH: solidcraft_ui_text::Catalog = solidcraft_ui_text::Catalog::new("en", "English", include_str!("../assets/shared-ui/en.json"));
    static HEBREW: solidcraft_ui_text::Catalog = solidcraft_ui_text::Catalog::new("he", "עברית", include_str!("../assets/shared-ui/he.json"));
    static CATALOGS: [&solidcraft_ui_text::Catalog; 2] = [&ENGLISH, &HEBREW];
    solidcraft_ui_text::install(&CATALOGS);
}

#[cfg(test)]
mod text_tests {
    /// Shared context menus and disclosures must render text rather than message IDs.
    #[test]
    fn host_catalog_resolves_shared_control_labels() {
        super::install_text();
        for id in ["ui.collapse", "ui.expand", "ui.cut", "ui.copy", "ui.paste"] {
            assert_ne!(solidcraft_ui_text::tr(id), id);
        }
    }
}
