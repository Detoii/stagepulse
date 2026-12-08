//! StagePulse design tokens: semantic motorsport-dark palette, `EM`-based layout metrics,
//! and a one-call [`apply_theme`] that restyles stock `egui` widgets globally.
//!
//! Pure `egui` — shared by the main `eframe` window and any host that renders from
//! `telemetry-ui` (Wayland layer-shell overlay, secondary viewports).

#[cfg(target_os = "windows")]
use egui::epaint::text::{FontData, FontTweak, HintingTarget, SmoothHinting};
use egui::style::{Selection, WidgetVisuals, Widgets};
use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Visuals, vec2};
#[cfg(target_os = "windows")]
use std::path::PathBuf;
#[cfg(target_os = "windows")]
use std::sync::{Arc, OnceLock};

/// Named font family for genuine Semibold weight (Windows `CascadiaMono.ttf` `wght=640`,
/// falling back to `Proportional` on platforms without a dedicated semibold face).
pub const SEMIBOLD_FONT_FAMILY: &str = "semibold";

/// Returns a font size snapped to `Cascadia Mono`'s exact integer pixel-advance grid at 1.0x DPI
/// (`advance = 1200 / 2048 = 75 / 128 em`, so `cells * 128 / 75` gives `cells.000 px/char` with
/// zero horizontal subpixel phase drift across long lines).
#[cfg(target_os = "windows")]
#[inline]
pub const fn ui_size(default_px: f32) -> f32 {
    // Map logical role sizes onto Cascadia Mono's exact integer cell advances:
    //  7 px/char = 11.9467 px (tabs, buttons, body, small, mono)
    //  8 px/char = 13.6533 px (emphasized subheaders / labels)
    //  9 px/char = 15.3600 px (card section titles)
    // 10 px/char = 17.0667 px (wordmark / headings)
    if default_px <= 13.0 {
        7.0 * 128.0 / 75.0
    } else if default_px <= 14.2 {
        8.0 * 128.0 / 75.0
    } else if default_px <= 16.0 {
        9.0 * 128.0 / 75.0
    } else {
        10.0 * 128.0 / 75.0
    }
}

#[cfg(not(target_os = "windows"))]
#[inline]
pub const fn ui_size(default_px: f32) -> f32 {
    default_px
}

/// Semantic color tokens. Reference these instead of ad-hoc `Color32::from_rgb(..)` literals.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Root panel / app canvas.
    pub bg_base: Color32,
    /// Top header bar, windows, popups.
    pub bg_elevated: Color32,
    /// Section cards.
    pub bg_card: Color32,
    /// Text fields, drag values, plot & meter tracks.
    pub bg_input: Color32,
    /// Status pills, inactive buttons/toggles.
    pub bg_pill: Color32,
    /// Card outlines, dividers, meter borders.
    pub border_subtle: Color32,
    /// Focused/hovered controls.
    pub border_strong: Color32,
    /// Primary labels & values.
    pub text_primary: Color32,
    /// Slider labels, subtitles, body text.
    pub text_secondary: Color32,
    /// Weak/helper text, footnotes.
    pub text_muted: Color32,
    /// Brand cyan, active tab underline, L-VCM trace.
    pub accent: Color32,
    /// Primary button fill, active toggle fill, selection fill.
    pub accent_fill: Color32,
    /// R-VCM trace / secondary telemetry.
    pub accent_secondary: Color32,
    /// Connected / active pills, R2 trigger.
    pub ok: Color32,
    /// Standby, dirty Save Config CTA, slip warning.
    pub warn: Color32,
    /// Callout warning banner fill.
    pub warn_bg: Color32,
    /// Disconnected, REC badge, lockup / L2.
    pub danger: Color32,
    /// Diagnostics log entries.
    pub danger_text: Color32,
}

pub const PALETTE: Palette = Palette {
    bg_base: Color32::from_rgb(11, 14, 20),
    bg_elevated: Color32::from_rgb(15, 20, 29),
    bg_card: Color32::from_rgb(17, 23, 34),
    bg_input: Color32::from_rgb(9, 12, 18),
    bg_pill: Color32::from_rgb(22, 29, 43),
    border_subtle: Color32::from_rgb(35, 45, 64),
    border_strong: Color32::from_rgb(56, 72, 100),
    text_primary: Color32::from_rgb(226, 232, 240),
    text_secondary: Color32::from_rgb(180, 194, 212),
    text_muted: Color32::from_rgb(130, 146, 168),
    accent: Color32::from_rgb(56, 189, 248),
    accent_fill: Color32::from_rgb(14, 116, 144),
    accent_secondary: Color32::from_rgb(129, 140, 248),
    ok: Color32::from_rgb(34, 197, 94),
    warn: Color32::from_rgb(250, 204, 21),
    warn_bg: Color32::from_rgba_unmultiplied_const(245, 158, 11, 28),
    danger: Color32::from_rgb(239, 68, 68),
    danger_text: Color32::from_rgb(252, 165, 165),
};

/// `EM`-proportional spacing, padding, and radii so layout stays consistent everywhere.
#[derive(Debug, Clone, Copy)]
pub struct Metrics {
    pub em: f32,
    pub pad_sm: i8,
    pub pad_md: i8,
    pub pad_lg: i8,
    pub gap_xs: f32,
    pub gap_sm: f32,
    pub gap_md: f32,
    pub gap_lg: f32,
    pub radius_sm: u8,
    pub radius_md: u8,
    pub radius_lg: u8,
    pub radius_pill: u8,
    pub control_h: f32,
}

pub const METRICS: Metrics = Metrics {
    em: 14.0,
    pad_sm: 6,
    pad_md: 10,
    pad_lg: 14,
    gap_xs: 4.0,
    gap_sm: 6.0,
    gap_md: 10.0,
    gap_lg: 14.0,
    radius_sm: 4,
    radius_md: 7,
    radius_lg: 10,
    radius_pill: 12,
    control_h: 26.0,
};

fn widget_visuals(fill: Color32, stroke: Color32, fg: Color32, expansion: f32) -> WidgetVisuals {
    WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: Stroke::new(1.0, stroke),
        corner_radius: CornerRadius::same(METRICS.radius_md),
        fg_stroke: Stroke::new(1.0, fg),
        expansion,
    }
}

/// The StagePulse motorsport-dark [`Visuals`].
pub fn visuals() -> Visuals {
    let p = PALETTE;
    let mut v = Visuals::dark();

    v.panel_fill = p.bg_base;
    v.window_fill = p.bg_elevated;
    v.window_stroke = Stroke::new(1.0, p.border_subtle);
    v.window_corner_radius = CornerRadius::same(METRICS.radius_lg);
    v.menu_corner_radius = CornerRadius::same(METRICS.radius_md);
    v.extreme_bg_color = p.bg_input;
    v.faint_bg_color = p.bg_card;
    v.code_bg_color = p.bg_input;
    v.text_edit_bg_color = Some(p.bg_input);
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.danger;
    v.weak_text_color = Some(p.text_muted);
    v.selection = Selection {
        bg_fill: p.accent_fill,
        stroke: Stroke::new(1.0, p.text_primary),
    };
    v.slider_trailing_fill = true;

    #[cfg(target_os = "windows")]
    {
        // Native Windows variable-weight Cascadia Mono on dark themes:
        // keep subpixel binning enabled so glyph spacing/kerning stays completely uniform
        // across 100% and 125% scaling, and use a 0.75 dark-mode coverage gamma to avoid
        // fuzzy halos without thinning curves.
        v.text_options = egui::epaint::TextOptions {
            color_transfer_function: egui::epaint::FontColorTransferFunction::Gamma(0.75),
            font_hinting: true,
            subpixel_binning: true,
            ..v.text_options
        };
    }

    v.widgets = Widgets {
        // Labels, separators, frames: body text in `text_secondary`, dividers in `border_subtle`.
        noninteractive: widget_visuals(p.bg_card, p.border_subtle, p.text_secondary, 0.0),
        inactive: widget_visuals(p.bg_pill, p.border_subtle, p.text_primary, 0.0),
        hovered: widget_visuals(
            Color32::from_rgb(28, 37, 54),
            p.border_strong,
            Color32::WHITE,
            1.0,
        ),
        active: widget_visuals(p.accent_fill, p.accent, Color32::WHITE, 1.0),
        open: widget_visuals(p.bg_elevated, p.border_strong, p.text_primary, 0.0),
    };
    v
}

/// One-call global theme: native fonts, visuals, spacing, and typography for every `egui` slot.
pub fn apply_theme(ctx: &egui::Context) {
    install_fonts(ctx);
    // Force dark so an OS light-mode preference cannot swap in stock light visuals.
    ctx.set_theme(egui::Theme::Dark);
    let visuals = visuals();
    ctx.all_styles_mut(|style| {
        style.visuals = visuals.clone();

        let m = METRICS;
        let s = &mut style.spacing;
        s.item_spacing = vec2(m.gap_md * 0.8, m.gap_sm);
        s.button_padding = vec2(m.pad_md as f32, m.gap_xs);
        s.window_margin = Margin::same(m.pad_lg);
        s.menu_margin = Margin::same(m.pad_sm);
        s.interact_size = vec2(40.0, m.control_h - 4.0);
        s.icon_width = m.em;
        s.icon_width_inner = m.em * 0.55;
        s.icon_spacing = m.gap_sm;
        s.slider_rail_height = 6.0;
        s.combo_height = 240.0;

        #[cfg(target_os = "windows")]
        {
            // Align text styles to Cascadia Mono's integer pixel-advance grid on Windows
            // (`7 / 8 / 9 / 10 px/char`) so every glyph lands on the same whole-pixel column.
            style.text_styles = [
                (
                    TextStyle::Heading,
                    FontId::new(ui_size(17.0), semibold_family()),
                ),
                (
                    TextStyle::Body,
                    FontId::new(ui_size(12.0), FontFamily::Proportional),
                ),
                (
                    TextStyle::Button,
                    FontId::new(ui_size(12.0), FontFamily::Proportional),
                ),
                (
                    TextStyle::Small,
                    FontId::new(ui_size(12.0), FontFamily::Proportional),
                ),
                (
                    TextStyle::Monospace,
                    FontId::new(ui_size(12.0), FontFamily::Monospace),
                ),
            ]
            .into();
        }
        #[cfg(not(target_os = "windows"))]
        {
            style.text_styles = [
                (TextStyle::Heading, FontId::new(18.5, semibold_family())),
                (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
                (
                    TextStyle::Button,
                    FontId::new(13.5, FontFamily::Proportional),
                ),
                (
                    TextStyle::Small,
                    FontId::new(12.0, FontFamily::Proportional),
                ),
                (
                    TextStyle::Monospace,
                    FontId::new(13.0, FontFamily::Monospace),
                ),
            ]
            .into();
        }
    });
}

/// Named semibold [`FontFamily`] (backed by `CascadiaMono.ttf` `wght=640`, falling back to
/// `consolab.ttf` / `seguisb.ttf` on Windows, and `Proportional` elsewhere).
pub fn semibold_family() -> FontFamily {
    FontFamily::Name(SEMIBOLD_FONT_FAMILY.into())
}

/// Semibold proportional font for wordmarks, section headers, and emphasized labels.
pub fn semibold(size: f32) -> FontId {
    FontId::new(ui_size(size), semibold_family())
}

/// Monospace font for live numeric readouts (tabular figures — no horizontal jitter).
pub fn mono(size: f32) -> FontId {
    FontId::new(ui_size(size), FontFamily::Monospace)
}

fn install_fonts(ctx: &egui::Context) {
    ctx.set_fonts(build_font_definitions());
}

fn build_font_definitions() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();

    #[cfg(target_os = "windows")]
    install_windows_native_fonts(&mut fonts);

    let prop_chain = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    fonts
        .families
        .entry(semibold_family())
        .or_insert(prop_chain);

    fonts
}

#[cfg(target_os = "windows")]
struct WindowsFontCache {
    regular: Option<Arc<FontData>>,
    semibold: Option<Arc<FontData>>,
    symbols: Option<Arc<FontData>>,
}

#[cfg(target_os = "windows")]
fn windows_font_tweak(weight: Option<f32>) -> FontTweak {
    // Use TrueType bytecode hinting in Smooth Normal mode with linear horizontal metrics
    // (`preserve_linear_metrics: true`) and `symmetric_rendering: false` + subpixel binning
    // enabled so character spacing stays completely uniform at both 100% and 125% DPI.
    let mut tweak = FontTweak {
        hinting: Some(true),
        hinting_target: HintingTarget::Smooth(SmoothHinting {
            light: false,
            symmetric_rendering: false,
            preserve_linear_metrics: true,
        }),
        subpixel_binning: Some(true),
        ..Default::default()
    };
    if let Some(wght) = weight {
        tweak.coords.push("wght", wght);
    }
    tweak
}

#[cfg(target_os = "windows")]
fn windows_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(2);
    if let Some(windir) = std::env::var_os("WINDIR") {
        dirs.push(PathBuf::from(windir).join("Fonts"));
    } else {
        dirs.push(PathBuf::from(r"C:\Windows\Fonts"));
    }
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(
            PathBuf::from(local_app_data)
                .join("Microsoft")
                .join("Windows")
                .join("Fonts"),
        );
    }
    dirs
}

#[cfg(target_os = "windows")]
fn load_first_windows_font(
    dirs: &[PathBuf],
    candidates: &[&str],
    weight: Option<f32>,
) -> Option<Arc<FontData>> {
    let tweak = windows_font_tweak(weight);
    for file_name in candidates {
        for dir in dirs {
            let path = dir.join(file_name);
            if let Ok(bytes) = std::fs::read(&path)
                && !bytes.is_empty()
            {
                return Some(Arc::new(FontData::from_owned(bytes).tweak(tweak.clone())));
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn windows_font_cache() -> &'static WindowsFontCache {
    static CACHE: OnceLock<WindowsFontCache> = OnceLock::new();
    CACHE.get_or_init(|| {
        let dirs = windows_font_dirs();
        // Use Cascadia Mono (uniform strokes, open apertures, variable weight) across the
        // Windows UI so text relies far less on RGB subpixel rendering (greatly reducing
        // fringing on non-RGB WOLED panels at 100% scaling while staying crisp on IPS).
        // Falls back cleanly to Consolas -> Segoe UI on Windows 10 without Cascadia Mono.
        let mono_regular = load_first_windows_font(
            &dirs,
            &["CascadiaMono.ttf", "consola.ttf", "segoeui.ttf"],
            Some(430.0),
        );
        let mono_semibold = load_first_windows_font(
            &dirs,
            &["CascadiaMono.ttf", "consolab.ttf", "seguisb.ttf"],
            Some(640.0),
        );
        let symbols = load_first_windows_font(&dirs, &["segoeui.ttf", "seguisym.ttf"], None);
        WindowsFontCache {
            regular: mono_regular,
            semibold: mono_semibold,
            symbols,
        }
    })
}

#[cfg(target_os = "windows")]
fn install_windows_native_fonts(fonts: &mut egui::FontDefinitions) {
    const WIN_REGULAR: &str = "stagepulse_win_regular";
    const WIN_SEMI: &str = "stagepulse_win_semibold";
    const WIN_SYM: &str = "stagepulse_win_symbols";

    let cache = windows_font_cache();

    let mut regular_prefix = Vec::new();
    if let Some(data) = &cache.regular {
        fonts
            .font_data
            .insert(WIN_REGULAR.to_owned(), Arc::clone(data));
        regular_prefix.push(WIN_REGULAR.to_owned());
    }

    let mut semi_prefix = Vec::new();
    if let Some(data) = &cache.semibold {
        fonts
            .font_data
            .insert(WIN_SEMI.to_owned(), Arc::clone(data));
        semi_prefix.push(WIN_SEMI.to_owned());
    }
    semi_prefix.extend(regular_prefix.iter().cloned());

    let mut sym_fallback = Vec::new();
    if let Some(data) = &cache.symbols {
        fonts.font_data.insert(WIN_SYM.to_owned(), Arc::clone(data));
        sym_fallback.push(WIN_SYM.to_owned());
    }

    let existing_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let existing_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let mut prop_chain =
        Vec::with_capacity(regular_prefix.len() + sym_fallback.len() + existing_prop.len());
    prop_chain.extend(regular_prefix.iter().cloned());
    prop_chain.extend(sym_fallback.iter().cloned());
    prop_chain.extend(existing_prop.iter().cloned());

    let mut semi_chain =
        Vec::with_capacity(semi_prefix.len() + sym_fallback.len() + existing_prop.len());
    semi_chain.extend(semi_prefix);
    semi_chain.extend(sym_fallback.iter().cloned());
    semi_chain.extend(existing_prop);

    let mut mono_chain =
        Vec::with_capacity(regular_prefix.len() + sym_fallback.len() + existing_mono.len());
    mono_chain.extend(regular_prefix);
    mono_chain.extend(sym_fallback);
    mono_chain.extend(existing_mono);

    fonts.families.insert(FontFamily::Proportional, prop_chain);
    fonts.families.insert(semibold_family(), semi_chain);
    fonts.families.insert(FontFamily::Monospace, mono_chain);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_theme_binds_all_font_families_and_windows_text_options() {
        let ctx = egui::Context::default();
        apply_theme(&ctx);

        let defs = build_font_definitions();
        assert!(defs.families.contains_key(&FontFamily::Proportional));
        assert!(defs.families.contains_key(&FontFamily::Monospace));
        assert!(defs.families.contains_key(&semibold_family()));

        #[cfg(target_os = "windows")]
        {
            assert!(
                !defs.families[&FontFamily::Proportional].is_empty(),
                "expected native Windows proportional font"
            );
            assert!(
                !defs.families[&semibold_family()].is_empty(),
                "expected native Windows semibold font"
            );
            assert!(
                !defs.families[&FontFamily::Monospace].is_empty(),
                "expected native Windows monospace font"
            );
            assert_eq!(
                defs.families[&FontFamily::Proportional].first(),
                defs.families[&FontFamily::Monospace].first(),
                "Proportional and Monospace should share the single regular Cascadia Mono face key"
            );

            let v = visuals();
            assert!(v.text_options.font_hinting);
            assert!(v.text_options.subpixel_binning);
            assert_eq!(
                v.text_options.color_transfer_function,
                egui::epaint::FontColorTransferFunction::Gamma(0.75)
            );

            // Verify every special symbol used across StagePulse UI resolves without tofu.
            // egui panics under `debug_assertions` if a TexturesDelta is dropped unapplied.
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let ui_chars = "StagePulse · – — … • Δ × +0.0% km/h";
                ui.ctx().fonts_mut(|f| {
                    assert!(f.has_glyphs(&FontId::proportional(14.0), ui_chars));
                    assert!(f.has_glyphs(&semibold(15.0), ui_chars));
                    assert!(f.has_glyphs(&mono(13.0), "0.0 km/h FL +0.0% Δ"));
                });
            });
            out.textures_delta.clear();
        }
    }
}
