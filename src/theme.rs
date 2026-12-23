//! Palette e geometria condivise: un'unica scala di spaziatura per tutta la UI.
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use std::sync::OnceLock;

pub const BACKGROUND: Color32 = Color32::from_rgb(13, 20, 47);
pub const PANEL: Color32 = Color32::from_rgb(13, 20, 47);
pub const SURFACE: Color32 = Color32::from_rgb(24, 36, 71);
pub const BORDER: Color32 = Color32::from_rgb(47, 57, 91);
pub const ACCENT: Color32 = Color32::from_rgb(252, 100, 147);
pub const BLUE: Color32 = Color32::from_rgb(96, 174, 239);
pub const TEXT: Color32 = Color32::from_rgb(246, 239, 248);
pub const MUTED: Color32 = Color32::from_rgb(165, 170, 199);
pub const WARNING: Color32 = Color32::from_rgb(255, 197, 112);
pub const DANGER: Color32 = Color32::from_rgb(255, 132, 159);
pub const GAP: f32 = 8.0;
pub const PADDING: i8 = 16;

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.spacing.item_spacing = Vec2::splat(GAP);
    style.spacing.button_padding = Vec2::new(14.0, 9.0);
    style.spacing.interact_size.y = 34.0;
    style.spacing.slider_width = 210.0;
    style.visuals.override_text_color = Some(TEXT);
    style.visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
    style.visuals.panel_fill = BACKGROUND;
    style.visuals.window_fill = PANEL;
    style.visuals.extreme_bg_color = BACKGROUND;
    style.visuals.faint_bg_color = PANEL;
    style.visuals.window_corner_radius = egui::CornerRadius::same(12);
    style.visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
    style.visuals.selection.bg_fill = Color32::from_rgb(42, 91, 91);
    style.visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    style.visuals.slider_trailing_fill = true;
    for widget in [
        &mut style.visuals.widgets.inactive,
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
    ] {
        widget.corner_radius = egui::CornerRadius::same(8);
        widget.bg_stroke = Stroke::new(1.0_f32, BORDER);
    }
    style.visuals.widgets.inactive.bg_fill = SURFACE;
    style.visuals.widgets.inactive.weak_bg_fill = SURFACE;
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(43, 61, 78);
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BLUE);
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(37, 79, 79);
    style.visuals.text_cursor.stroke = Stroke::new(2.0_f32, ACCENT);
    style
        .text_styles
        .insert(egui::TextStyle::Heading, egui::FontId::proportional(23.0));
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
    ctx.set_style(style);
}

/// Il font proporzionale predefinito di egui (Ubuntu Light) non contiene le
/// frecce (U+2190–U+2199), che apparivano come quadratini. Noto Sans Symbols
/// (OFL, vedi packaging/assets/fonts/) viene aggiunto in coda come riserva:
/// interviene solo per i glifi mancanti senza cambiare il resto del testo.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "noto-sans-symbols".into(),
        egui::FontData::from_static(include_bytes!(
            "../packaging/assets/fonts/noto-sans-symbols.ttf"
        ))
        .into(),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("noto-sans-symbols".into());
    }
    if let Some(cjk_bytes) = load_system_cjk_font() {
        fonts.font_data.insert(
            "system-cjk".into(),
            egui::FontData::from_static(cjk_bytes).into(),
        );
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .push("system-cjk".into());
        }
    }
    ctx.set_fonts(fonts);
}

fn load_system_cjk_font() -> Option<&'static [u8]> {
    static CJK_FONT: OnceLock<Option<&'static [u8]>> = OnceLock::new();
    *CJK_FONT.get_or_init(|| {
        const CANDIDATES: &[&str] = &[
            #[cfg(target_os = "macos")]
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            #[cfg(target_os = "macos")]
            "/System/Library/Fonts/STHeiti Light.ttc",
            #[cfg(target_os = "macos")]
            "/System/Library/Fonts/STHeiti Medium.ttc",
            #[cfg(target_os = "windows")]
            "C:\\Windows\\Fonts\\msyh.ttc",
            #[cfg(target_os = "windows")]
            "C:\\Windows\\Fonts\\simsun.ttc",
            #[cfg(target_os = "linux")]
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            #[cfg(target_os = "linux")]
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            #[cfg(target_os = "linux")]
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        ];
        CANDIDATES.iter().find_map(|path| {
            let bytes = std::fs::read(path).ok()?;
            Some(&*Box::leak(bytes.into_boxed_slice()))
        })
    })
}

pub fn panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .inner_margin(egui::Margin::same(PADDING))
}

pub fn card(ui: &mut egui::Ui, number: &str, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(10)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(number).small().strong().color(ACCENT));
                ui.label(RichText::new(title).strong());
            });
            ui.add_space(6.0);
            body(ui);
        });
    ui.add_space(6.0);
}

/// Card compatta con checkbox integrata nella riga del titolo: quando è
/// disattivata si «spegne» visivamente (sfondo, bordo e testi attenuati).
pub fn toggle_card(
    ui: &mut egui::Ui,
    number: &str,
    title: &str,
    enabled: &mut bool,
    has_body: bool,
    body: impl FnOnce(&mut egui::Ui),
) {
    let active = *enabled;
    let fill = if active {
        SURFACE
    } else {
        Color32::from_rgb(15, 24, 52)
    };
    let stroke = if active {
        Stroke::new(1.0_f32, BORDER)
    } else {
        Stroke::new(1.0_f32, BORDER.gamma_multiply(0.45))
    };
    let num_color = if active {
        ACCENT
    } else {
        MUTED.gamma_multiply(0.6)
    };
    let title_color = if active { TEXT } else { MUTED };
    egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(10)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add(egui::Checkbox::without_text(enabled));
                ui.label(RichText::new(number).small().strong().color(num_color));
                if ui
                    .add(
                        egui::Label::new(RichText::new(title).strong().color(title_color))
                            .sense(egui::Sense::click()),
                    )
                    .clicked()
                {
                    *enabled = !*enabled;
                }
            });
            if has_body {
                ui.add_space(6.0);
                ui.add_enabled_ui(*enabled, body);
            }
        });
    ui.add_space(6.0);
}

/// Bottone principale, largo 230 px: la stessa misura del bottone
/// «Apri cartella dei risultati» nella barra in basso, così sono identici.
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong().color(BACKGROUND))
        .fill(ACCENT)
        .stroke(Stroke::NONE)
        .min_size(Vec2::new(230.0, 40.0))
}

/// Campo di testo a riga singola con testo centrato verticalmente e padding uniforme.
pub fn text_input(text: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .vertical_align(egui::Align::Center)
        .margin(egui::Margin::symmetric(10, 7))
        .min_size(Vec2::new(0.0, 34.0))
}

/// Campo numerico (DragValue) con altezza e spaziatura coerenti con i campi di testo.
pub fn number_input<'a, Num: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    value: &'a mut Num,
    width: f32,
    build: impl FnOnce(egui::DragValue<'a>) -> egui::DragValue<'a>,
) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = Vec2::new(10.0, 7.0);
        ui.add_sized([width, 34.0], build(egui::DragValue::new(value)))
    })
    .inner
}

/// Logo vettoriale, senza font di icone o asset esterni.
pub fn logo(ui: &mut egui::Ui, texture: &egui::TextureHandle, size: f32) {
    ui.add(egui::Image::new(texture).fit_to_exact_size(Vec2::splat(size)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Senza il font di riserva queste frecce diventavano quadratini (tofu).
    #[test]
    fn arrows_have_a_real_glyph_after_the_fallback_font() {
        let ctx = egui::Context::default();
        apply(&ctx);
        // I font sono disponibili solo dopo la prima Context::run().
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                let font_id = egui::FontId::new(14.0, family.clone());
                assert!(
                    ctx.fonts(|fonts| fonts.has_glyphs(&font_id, "←↑→↓↔↕↖↗↘↙")),
                    "frecce senza glifi in {family:?}"
                );
            }
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn chinese_has_real_glyphs_from_system_font() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let font_id = egui::FontId::new(14.0, egui::FontFamily::Proportional);
            assert!(
                ctx.fonts(|fonts| fonts.has_glyphs(&font_id, "中文压缩图片")),
                "caratteri cinesi senza glifi"
            );
        });
    }
}
