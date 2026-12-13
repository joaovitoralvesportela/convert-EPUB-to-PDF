//! Aparência da interface: tipografia, espaçamentos e cores de destaque.

use eframe::egui::{self, Color32, CornerRadius, FontId, TextStyle};

/// Cor de destaque (botão principal, seleção).
pub const ACCENT: Color32 = Color32::from_rgb(0x1B, 0x6B, 0x76);
const ACCENT_TEXT_LIGHT: Color32 = Color32::from_rgb(0x14, 0x57, 0x61);
const ACCENT_TEXT_DARK: Color32 = Color32::from_rgb(0x72, 0xCC, 0xD6);

pub const OK_LIGHT: Color32 = Color32::from_rgb(0x1E, 0x7B, 0x45);
pub const OK_DARK: Color32 = Color32::from_rgb(0x66, 0xD0, 0x8B);
pub const ERR_LIGHT: Color32 = Color32::from_rgb(0xB4, 0x23, 0x18);
pub const ERR_DARK: Color32 = Color32::from_rgb(0xFF, 0x8A, 0x7A);

pub fn apply(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(TextStyle::Heading, FontId::proportional(24.0));
        style.text_styles.insert(TextStyle::Body, FontId::proportional(15.0));
        style.text_styles.insert(TextStyle::Button, FontId::proportional(15.0));
        style.text_styles.insert(TextStyle::Small, FontId::proportional(12.5));
        style.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.5));

        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(14.0, 6.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.slider_width = 170.0;

        let dark = style.visuals.dark_mode;
        let v = &mut style.visuals;
        let radius = CornerRadius::same(8);
        v.widgets.noninteractive.corner_radius = radius;
        v.widgets.inactive.corner_radius = radius;
        v.widgets.hovered.corner_radius = radius;
        v.widgets.active.corner_radius = radius;
        v.widgets.open.corner_radius = radius;
        v.window_corner_radius = CornerRadius::same(12);

        let accent_text = if dark { ACCENT_TEXT_DARK } else { ACCENT_TEXT_LIGHT };
        v.selection.bg_fill = ACCENT;
        v.selection.stroke.color = Color32::WHITE;
        v.hyperlink_color = accent_text;
        v.widgets.hovered.bg_stroke.color = accent_text;
    });
}

pub fn ok_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { OK_DARK } else { OK_LIGHT }
}

pub fn err_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { ERR_DARK } else { ERR_LIGHT }
}
