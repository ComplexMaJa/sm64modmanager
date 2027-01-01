#![allow(dead_code)]

use std::sync::{Arc, OnceLock};

use egui::epaint::{Mesh, Vertex};
use egui::{
    Color32, ColorImage, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Painter,
    Pos2, Rect, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, Visuals,
    epaint::Shadow, pos2, vec2,
};

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    let rp = ((r as u16 * a as u16 + 127) / 255) as u8;
    let gp = ((g as u16 * a as u16 + 127) / 255) as u8;
    let bp = ((b as u16 * a as u16 + 127) / 255) as u8;
    Color32::from_rgba_premultiplied(rp, gp, bp, a)
}

// ---------------------------------------------------------------------------
// Exact Color Palette (pixel-sampled from reference & ui-spec #6)
// ---------------------------------------------------------------------------

// Surfaces & Chrome
pub const SIDEBAR_SKY_TOP: Color32 = Color32::from_rgb(0x5B, 0xA9, 0xF8);
pub const SIDEBAR_SKY_BOTTOM: Color32 = Color32::from_rgb(0x67, 0xB5, 0xFD);
pub const SIDEBAR_SKY_HAIRLINE: Color32 = Color32::from_rgb(0xD8, 0xEC, 0xFF);

pub const TOP_SKY_TOP: Color32 = Color32::from_rgb(0x66, 0xB4, 0xFE);
pub const TOP_SKY_MID: Color32 = Color32::from_rgb(0x78, 0xB8, 0xFD);
pub const TOP_SKY_BOTTOM: Color32 = Color32::from_rgb(0xA8, 0xDA, 0xFF);

pub const SIDEBAR_BG: Color32 = Color32::from_rgb(0xF8, 0xF1, 0xEB);
pub const SIDEBAR_DIVIDER: Color32 = Color32::from_rgb(0xEB, 0xE3, 0xDC);
pub const CANVAS_BG: Color32 = Color32::from_rgb(0xFD, 0xF6, 0xEE);

pub const HERO_CARD_BG: Color32 = Color32::from_rgb(0xFA, 0xF3, 0xEB);
pub const HERO_CARD_HIGHLIGHT: Color32 = rgba(0xFF, 0xFF, 0xFF, 0xD9);

pub const CARD_BG: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
pub const CARD_BORDER: Color32 = Color32::from_rgb(0xE8, 0xE1, 0xDA);
pub const CARD_BORDER_HOVER: Color32 = Color32::from_rgb(0x93, 0xC5, 0xFD);

pub const TOP_PILL_BG: Color32 = rgba(0xEC, 0xF5, 0xFE, 0xEB);
pub const TOP_PILL_BG_HOVER: Color32 = rgba(0xF6, 0xFA, 0xFF, 0xF5);
pub const TOP_PILL_BORDER: Color32 = Color32::from_rgb(0xC8, 0xDF, 0xF7);
pub const KEYCAP_BG: Color32 = Color32::from_rgb(0xDC, 0xE8, 0xF6);
pub const KEYCAP_TEXT: Color32 = Color32::from_rgb(0x47, 0x55, 0x69);

pub const DOCK_BG: Color32 = Color32::from_rgb(0xFB, 0xF4, 0xEE);
pub const DOCK_BORDER: Color32 = Color32::from_rgb(0xEF, 0xE7, 0xDE);
pub const DOCK_CARD_BORDER: Color32 = Color32::from_rgb(0xE9, 0xE2, 0xDB);
pub const STATUS_PILL_BG: Color32 = rgba(0xF4, 0xF6, 0xF1, 0xF5);
pub const WINDOW_OUTER_BORDER: Color32 = Color32::from_rgb(0xCB, 0xD5, 0xE1);

// Brand & Interactive Accents
pub const NAV_ACTIVE_TOP: Color32 = Color32::from_rgb(0x25, 0x71, 0xE9);
pub const NAV_ACTIVE_BOTTOM: Color32 = Color32::from_rgb(0x24, 0x71, 0xE8);
pub const NAV_HOVER_BG: Color32 = Color32::from_rgb(0xEF, 0xE6, 0xDC);
pub const NAV_INACTIVE_ICON: Color32 = Color32::from_rgb(0x4B, 0x55, 0x63);

pub const INSTALL_TOP: Color32 = Color32::from_rgb(0x28, 0x83, 0xF2);
pub const INSTALL_BOTTOM: Color32 = Color32::from_rgb(0x24, 0x73, 0xDF);
pub const INSTALL_HOVER_TOP: Color32 = Color32::from_rgb(0x34, 0x8D, 0xF7);
pub const INSTALL_HOVER_BOTTOM: Color32 = Color32::from_rgb(0x2A, 0x7C, 0xE8);
pub const INSTALL_PRESSED: Color32 = Color32::from_rgb(0x1D, 0x63, 0xC9);

pub const LAUNCH_TOP: Color32 = Color32::from_rgb(0xF0, 0x58, 0x54);
pub const LAUNCH_BOTTOM: Color32 = Color32::from_rgb(0xD1, 0x23, 0x25);
pub const LAUNCH_HOVER_TOP: Color32 = Color32::from_rgb(0xF4, 0x6B, 0x67);
pub const LAUNCH_HOVER_BOTTOM: Color32 = Color32::from_rgb(0xDC, 0x2C, 0x2E);
pub const LAUNCH_PRESSED: Color32 = Color32::from_rgb(0xB8, 0x1E, 0x20);
pub const LAUNCH_CHEVRON_TOP: Color32 = Color32::from_rgb(0xE0, 0x33, 0x30);
pub const LAUNCH_CHEVRON_BOTTOM: Color32 = Color32::from_rgb(0xC4, 0x1F, 0x22);
pub const SPLIT_DIVIDER: Color32 = rgba(0xFF, 0xFF, 0xFF, 0x40);

pub const NEUTRAL_BTN_BG: Color32 = Color32::from_rgb(0xEB, 0xE5, 0xDF);
pub const NEUTRAL_BTN_HOVER: Color32 = Color32::from_rgb(0xE2, 0xDB, 0xD3);
pub const NEUTRAL_BTN_BORDER: Color32 = Color32::from_rgb(0xDC, 0xD4, 0xCC);
pub const NEUTRAL_BTN_TEXT: Color32 = Color32::from_rgb(0x26, 0x2B, 0x31);

pub const INSTALLED_TOP: Color32 = Color32::from_rgb(0x4B, 0xAB, 0x34);
pub const INSTALLED_BOTTOM: Color32 = Color32::from_rgb(0x3B, 0x96, 0x2D);
pub const INSTALLED_HOVER_TOP: Color32 = Color32::from_rgb(0x55, 0xB8, 0x3E);
pub const INSTALLED_HOVER_BOTTOM: Color32 = Color32::from_rgb(0x42, 0xA3, 0x34);

pub const UPDATE_TOP: Color32 = Color32::from_rgb(0xFD, 0xC8, 0x46);
pub const UPDATE_BOTTOM: Color32 = Color32::from_rgb(0xFC, 0xBB, 0x38);
pub const UPDATE_HOVER_TOP: Color32 = Color32::from_rgb(0xFF, 0xD1, 0x5C);
pub const UPDATE_HOVER_BOTTOM: Color32 = Color32::from_rgb(0xFC, 0xC4, 0x4A);
pub const UPDATE_TEXT: Color32 = Color32::from_rgb(0x2B, 0x21, 0x06);

pub const UPDATES_RED: Color32 = Color32::from_rgb(0xCC, 0x21, 0x29);
pub const INSTALLED_BADGE_BG: Color32 = Color32::from_rgb(0xDD, 0xE1, 0xEC);
pub const INSTALLED_BADGE_TEXT: Color32 = Color32::from_rgb(0x2D, 0x36, 0x47);

pub const HERO_META_VERSION_BG: Color32 = Color32::from_rgb(0xE4, 0xE9, 0xF3);
pub const HERO_META_PLAYERS_BG: Color32 = Color32::from_rgb(0xE0, 0xE9, 0xF0);
pub const HERO_META_TEXT: Color32 = Color32::from_rgb(0x33, 0x41, 0x55);

pub const FEATURED_PILL_BG: Color32 = Color32::from_rgb(0xF5, 0xD2, 0x52);
pub const FEATURED_PILL_TEXT: Color32 = Color32::from_rgb(0x2B, 0x21, 0x06);
pub const STAR_GOLD: Color32 = Color32::from_rgb(0xF7, 0xB8, 0x1B);

pub const TOGGLE_ACTIVE_BG: Color32 = Color32::from_rgb(0x34, 0x85, 0xF4);
pub const TOGGLE_INACTIVE_TEXT: Color32 = Color32::from_rgb(0x5D, 0x67, 0x74);
pub const TOGGLE_INACTIVE_BORDER: Color32 = Color32::from_rgb(0xE4, 0xDD, 0xD6);

pub const LINK_BLUE: Color32 = Color32::from_rgb(0x25, 0x63, 0xEB);
pub const CLOSE_HOVER_RED: Color32 = Color32::from_rgb(0xE8, 0x11, 0x23);
pub const MODAL_SCRIM: Color32 = rgba(0x0F, 0x17, 0x2A, 0x73);

// Typography & Semantic Status
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0x1F, 0x25, 0x2C);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0x52, 0x5C, 0x68);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x6B, 0x75, 0x83);
pub const TEXT_INVERSE: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
pub const SIDEBAR_SUBTITLE: Color32 = Color32::from_rgb(0xEA, 0xF4, 0xFF);
pub const BANNER_SUBTITLE: Color32 = Color32::from_rgb(0xEA, 0xF2, 0xFF);

pub const SUCCESS_TEXT: Color32 = Color32::from_rgb(0x16, 0x8A, 0x32);
pub const SUCCESS_BG: Color32 = Color32::from_rgb(0xDC, 0xFC, 0xE7);
pub const INFO_TEXT: Color32 = Color32::from_rgb(0x1D, 0x4E, 0xD8);
pub const INFO_BG: Color32 = Color32::from_rgb(0xDB, 0xEA, 0xFE);
pub const WARNING_TEXT: Color32 = Color32::from_rgb(0x92, 0x40, 0x0E);
pub const WARNING_BG: Color32 = Color32::from_rgb(0xFE, 0xF3, 0xC7);
pub const ERROR_TEXT: Color32 = Color32::from_rgb(0xB9, 0x1C, 0x1C);
pub const ERROR_BG: Color32 = Color32::from_rgb(0xFE, 0xE2, 0xE2);
pub const DISABLED_TEXT: Color32 = Color32::from_rgb(0x94, 0xA3, 0xB8);
pub const DISABLED_BG: Color32 = Color32::from_rgb(0xE2, 0xE8, 0xF0);

// Featured Banner Default Gradient & Scrim
pub const FEATURED_FALLBACK_LEFT: Color32 = Color32::from_rgb(0x14, 0x46, 0x88);
pub const FEATURED_FALLBACK_MID: Color32 = Color32::from_rgb(0x2F, 0x8E, 0xE5);
pub const FEATURED_FALLBACK_RIGHT: Color32 = Color32::from_rgb(0x14, 0x1E, 0x40);
pub const FEATURED_SCRIM_0: Color32 = rgba(0x0E, 0x28, 0x52, 0xD9);
pub const FEATURED_SCRIM_45: Color32 = rgba(0x0E, 0x28, 0x52, 0xA6);
pub const FEATURED_SCRIM_78: Color32 = rgba(0x0E, 0x28, 0x52, 0x1A);
pub const FEATURED_SCRIM_100: Color32 = rgba(0x0E, 0x28, 0x52, 0x40);
pub const FEATURED_META_BG: Color32 = rgba(0xDD, 0xE9, 0xFA, 0xE6);
pub const FEATURED_META_TEXT: Color32 = Color32::from_rgb(0x17, 0x35, 0x5B);

// Progress & Dock Controls
pub const PROGRESS_TRACK: Color32 = Color32::from_rgb(0xDC, 0xE0, 0xEA);
pub const PROGRESS_LEFT: Color32 = Color32::from_rgb(0x28, 0x78, 0xE6);
pub const PROGRESS_RIGHT: Color32 = Color32::from_rgb(0x38, 0xA4, 0xF2);
pub const PROGRESS_SHIMMER: Color32 = Color32::from_rgb(0x7A, 0xC2, 0xFA);
pub const ICON_BTN_BG: Color32 = Color32::from_rgb(0xF1, 0xF5, 0xF9);
pub const ICON_BTN_HOVER: Color32 = Color32::from_rgb(0xE2, 0xE8, 0xF0);
pub const ICON_BTN_FG: Color32 = Color32::from_rgb(0x33, 0x41, 0x55);

// Pastel tag pairs from ui-spec #6 for deterministic fallback
const PASTEL_PALETTES: [(Color32, Color32); 10] = [
    (Color32::from_rgb(0xB8, 0xDC, 0xFF), Color32::from_rgb(0x12, 0x4B, 0x8A)), // Environment
    (Color32::from_rgb(0xDF, 0xCE, 0xF8), Color32::from_rgb(0x4C, 0x1D, 0x95)), // Lua
    (Color32::from_rgb(0xFF, 0xD0, 0xCA), Color32::from_rgb(0x8F, 0x1D, 0x14)), // Characters
    (Color32::from_rgb(0xD8, 0xD6, 0xFA), Color32::from_rgb(0x31, 0x2E, 0x81)), // Models
    (Color32::from_rgb(0xB8, 0xE3, 0xFF), Color32::from_rgb(0x0C, 0x4A, 0x6E)), // Graphics
    (Color32::from_rgb(0xB9, 0xF2, 0xC2), Color32::from_rgb(0x14, 0x53, 0x2D)), // Maps
    (Color32::from_rgb(0xFC, 0xE5, 0xA6), Color32::from_rgb(0x78, 0x35, 0x0F)), // Multiplayer
    (Color32::from_rgb(0xC4, 0xDD, 0xFB), Color32::from_rgb(0x1E, 0x3A, 0x8A)), // Interface
    (Color32::from_rgb(0xFC, 0xC8, 0xE6), Color32::from_rgb(0x83, 0x18, 0x43)), // Retro / Audio
    (Color32::from_rgb(0xC7, 0xF2, 0xEE), Color32::from_rgb(0x11, 0x5E, 0x59)), // DynOS / Library
];

/// Maps real SM64CoopDX categories and tags to exact pastel `(bg, text)` pairs.
/// Uses deterministic FNV-1a hashing across the curated pastel set for unknown tags.
pub fn tag_colors(tag: &str) -> (Color32, Color32) {
    let key = tag.trim().to_ascii_lowercase();
    match key.as_str() {
        "environment" | "sky" | "day/night" | "weather" | "lighting" => PASTEL_PALETTES[0],
        "lua" | "scripting" | "api" | "administrative / utility" | "administrative"
        | "utility" | "command (legacy)" | "command" => PASTEL_PALETTES[1],
        "characters" | "custom characters" | "character select" | "character"
        | "with moveset" | "player" | "joke" => PASTEL_PALETTES[2],
        "models" | "model" | "animations" | "animation" => PASTEL_PALETTES[3],
        "graphics" | "visuals" | "graphics / ui" | "shader" | "textures" | "water" => {
            PASTEL_PALETTES[4]
        }
        "maps" | "levels" | "rom hacks" | "rom hack" | "romhack" | "game mode levels"
        | "stage" | "course" => PASTEL_PALETTES[5],
        "multiplayer" | "gamemode" | "game modes" | "game mode" | "game modifiers"
        | "player modifiers" | "movesets" | "moveset" | "coop" => PASTEL_PALETTES[6],
        "interface" | "hud" | "ui" | "menu" => PASTEL_PALETTES[7],
        "retro" | "audio" | "music" | "audio / music" | "sound" | "voice" => PASTEL_PALETTES[8],
        "dynos" | "library" | "resources" | "widdlepets" | "pet" | "pets" => PASTEL_PALETTES[9],
        _ => {
            if key.contains("character") || key.contains("joke") {
                PASTEL_PALETTES[2]
            } else if key.contains("dynos") || key.contains("pet") || key.contains("resource") {
                PASTEL_PALETTES[9]
            } else if key.contains("hack") || key.contains("map") || key.contains("level") {
                PASTEL_PALETTES[5]
            } else if key.contains("graphic") || key.contains("visual") {
                PASTEL_PALETTES[4]
            } else if key.contains("audio") || key.contains("music") || key.contains("retro") {
                PASTEL_PALETTES[8]
            } else if key.contains("hud") || key.contains("ui") || key.contains("interface") {
                PASTEL_PALETTES[7]
            } else if key.contains("mode") || key.contains("moveset") || key.contains("modifier") {
                PASTEL_PALETTES[6]
            } else if key.contains("lua") || key.contains("util") || key.contains("admin") {
                PASTEL_PALETTES[1]
            } else if key.contains("anim") || key.contains("model") {
                PASTEL_PALETTES[3]
            } else {
                // Deterministic FNV-1a hash
                let mut hash: u32 = 2166136261;
                for b in key.bytes() {
                    hash ^= b as u32;
                    hash = hash.wrapping_mul(16777619);
                }
                PASTEL_PALETTES[(hash as usize) % PASTEL_PALETTES.len()]
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Fonts (bundled static Nunito weights, SIL OFL 1.1)
// ---------------------------------------------------------------------------

pub const FONT_SEMIBOLD: &str = "NunitoSemiBold";
pub const FONT_BOLD: &str = "NunitoBold";
pub const FONT_EXTRABOLD: &str = "NunitoExtraBold";

const NUNITO_REGULAR: &[u8] = include_bytes!("../assets/fonts/Nunito-Regular.ttf");
const NUNITO_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Nunito-SemiBold.ttf");
const NUNITO_BOLD: &[u8] = include_bytes!("../assets/fonts/Nunito-Bold.ttf");
const NUNITO_EXTRABOLD: &[u8] = include_bytes!("../assets/fonts/Nunito-ExtraBold.ttf");

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let default_fallbacks = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    fonts
        .font_data
        .insert("NunitoRegular".to_owned(), Arc::new(FontData::from_static(NUNITO_REGULAR)));
    fonts
        .font_data
        .insert(FONT_SEMIBOLD.to_owned(), Arc::new(FontData::from_static(NUNITO_SEMIBOLD)));
    fonts
        .font_data
        .insert(FONT_BOLD.to_owned(), Arc::new(FontData::from_static(NUNITO_BOLD)));
    fonts
        .font_data
        .insert(FONT_EXTRABOLD.to_owned(), Arc::new(FontData::from_static(NUNITO_EXTRABOLD)));

    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "NunitoRegular".to_owned());

    for name in [FONT_SEMIBOLD, FONT_BOLD, FONT_EXTRABOLD] {
        let mut chain = Vec::with_capacity(default_fallbacks.len() + 2);
        chain.push(name.to_owned());
        chain.push("NunitoRegular".to_owned());
        chain.extend(default_fallbacks.iter().cloned());
        fonts
            .families
            .insert(FontFamily::Name(name.into()), chain);
    }

    ctx.set_fonts(fonts);
}

pub fn font_regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_SEMIBOLD.into()))
}

pub fn font_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_BOLD.into()))
}

pub fn font_extrabold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_EXTRABOLD.into()))
}

pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn configure_visuals(ctx: &egui::Context) {
    let mut visuals = Visuals::light();
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.panel_fill = CANVAS_BG;
    visuals.window_fill = CARD_BG;
    visuals.extreme_bg_color = CARD_BG;
    visuals.faint_bg_color = Color32::from_rgb(0xF6, 0xF0, 0xE8);
    visuals.hyperlink_color = LINK_BLUE;
    visuals.warn_fg_color = WARNING_TEXT;
    visuals.error_fg_color = ERROR_TEXT;
    visuals.window_corner_radius = CornerRadius::same(16);
    visuals.menu_corner_radius = CornerRadius::same(12);
    visuals.window_stroke = Stroke::new(1.0_f32, CARD_BORDER);
    visuals.window_shadow = modal_shadow();
    visuals.popup_shadow = pill_shadow();
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0x25, 0x71, 0xE9, 0x2E);
    visuals.selection.stroke = Stroke::new(1.0_f32, INFO_TEXT);

    let r8 = CornerRadius::same(8);
    visuals.widgets.noninteractive.bg_fill = CARD_BG;
    visuals.widgets.noninteractive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, CARD_BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.noninteractive.corner_radius = r8;

    visuals.widgets.inactive.bg_fill = Color32::from_rgb(0xF1, 0xF5, 0xF9);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(0xF3, 0xED, 0xE6);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.5_f32, Color32::from_rgb(0x94, 0xA3, 0xB8));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.2_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = r8;

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0xF8, 0xFB, 0xFF);
    visuals.widgets.hovered.weak_bg_fill = NAV_HOVER_BG;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, CARD_BORDER_HOVER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.4_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = r8;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = INFO_BG;
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(0xE6, 0xDE, 0xD5);
    visuals.widgets.active.bg_stroke = Stroke::new(1.2_f32, NAV_ACTIVE_TOP);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, TEXT_PRIMARY);
    visuals.widgets.active.corner_radius = r8;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = CARD_BG;
    visuals.widgets.open.weak_bg_fill = NAV_HOVER_BG;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, CARD_BORDER_HOVER);
    visuals.widgets.open.fg_stroke = Stroke::new(1.3_f32, TEXT_PRIMARY);
    visuals.widgets.open.corner_radius = r8;

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = vec2(8.0, 6.0);
    style.spacing.button_padding = vec2(10.0, 6.0);
    style.spacing.interact_size = vec2(32.0, 28.0);
    style.spacing.scroll = egui::style::ScrollStyle::floating();
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating_width = 6.0;
    style.spacing.scroll.handle_min_length = 28.0;
    style.spacing.scroll.foreground_color = false;
    style.spacing.scroll.dormant_background_opacity = 0.0;
    style.spacing.scroll.active_background_opacity = 0.0;
    style.spacing.scroll.interact_background_opacity = 0.08;
    style.spacing.scroll.dormant_handle_opacity = 0.30;
    style.spacing.scroll.active_handle_opacity = 0.52;
    style.spacing.scroll.interact_handle_opacity = 0.78;
    style.spacing.tooltip_width = 340.0;
    style.interaction.tooltip_delay = 0.35;

    style.text_styles.insert(egui::TextStyle::Heading, font_bold(18.0));
    style.text_styles.insert(egui::TextStyle::Body, font_regular(13.0));
    style.text_styles.insert(egui::TextStyle::Button, font_semibold(12.5));
    style.text_styles.insert(egui::TextStyle::Small, font_regular(11.0));
    style.text_styles.insert(egui::TextStyle::Monospace, font_mono(11.5));

    ctx.set_style(style);
}

// ---------------------------------------------------------------------------
// Bundled Assets & Textures
// ---------------------------------------------------------------------------

const SIDEBAR_CASTLE_PNG: &[u8] = include_bytes!("../assets/sidebar_castle_hills.png");
const HERO_SKY_PNG: &[u8] = include_bytes!("../assets/hero_sky_backdrop.png");
const HERO_EMBLEM_PNG: &[u8] = include_bytes!("../assets/hero_mario_emblem.png");
const APP_STAR_PNG: &[u8] = include_bytes!("../assets/app_star_icon.png");
const PLACEHOLDER_THUMB_PNG: &[u8] = include_bytes!("../assets/mod_placeholder_thumb.png");

fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h, img.into_raw()))
}

fn load_texture_from_png(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<TextureHandle> {
    let (w, h, rgba) = decode_png_rgba(bytes)?;
    let image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    Some(ctx.load_texture(name, image, TextureOptions::LINEAR))
}

fn cached_app_star_rgba() -> Option<&'static (u32, u32, Vec<u8>)> {
    static STAR_CACHE: OnceLock<Option<(u32, u32, Vec<u8>)>> = OnceLock::new();
    STAR_CACHE
        .get_or_init(|| decode_png_rgba(APP_STAR_PNG))
        .as_ref()
}

pub fn load_window_icon() -> Option<egui::IconData> {
    let (width, height, rgba) = cached_app_star_rgba()?;
    Some(egui::IconData {
        rgba: rgba.clone(),
        width: *width,
        height: *height,
    })
}

pub struct ThemeTextures {
    pub sidebar_castle: Option<TextureHandle>,
    pub hero_sky: Option<TextureHandle>,
    pub hero_emblem: Option<TextureHandle>,
    /// Actual SM64CoopDX executable icon extracted at runtime from `sm64coopdx.exe`.
    pub game_icon: Option<TextureHandle>,
    pub app_star: Option<TextureHandle>,
    pub placeholder_thumb: Option<TextureHandle>,
}

impl ThemeTextures {
    pub fn load(ctx: &egui::Context) -> Self {
        Self {
            sidebar_castle: load_texture_from_png(ctx, "theme_sidebar_castle", SIDEBAR_CASTLE_PNG),
            hero_sky: load_texture_from_png(ctx, "theme_hero_sky", HERO_SKY_PNG),
            hero_emblem: load_texture_from_png(ctx, "theme_hero_emblem", HERO_EMBLEM_PNG),
            game_icon: None,
            app_star: cached_app_star_rgba().map(|(w, h, rgba)| {
                let image = ColorImage::from_rgba_unmultiplied([*w as usize, *h as usize], rgba);
                ctx.load_texture("theme_app_star", image, TextureOptions::LINEAR)
            }),
            placeholder_thumb: load_texture_from_png(
                ctx,
                "theme_placeholder_thumb",
                PLACEHOLDER_THUMB_PNG,
            ),
        }
    }

    pub fn set_game_icon(&mut self, ctx: &egui::Context, icon: Option<(u32, u32, Vec<u8>)>) {
        self.game_icon = icon.and_then(|(w, h, rgba)| {
            if w == 0 || h == 0 || rgba.len() != (w as usize) * (h as usize) * 4 {
                return None;
            }
            let image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            Some(ctx.load_texture("theme_game_exe_icon", image, TextureOptions::LINEAR))
        });
    }
}

// ---------------------------------------------------------------------------
// Shadows
// ---------------------------------------------------------------------------

pub fn card_shadow() -> Shadow {
    Shadow {
        offset: [0, 2],
        blur: 8,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0x2B, 0x24, 0x1D, 0x14),
    }
}

pub fn hover_card_shadow() -> Shadow {
    Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0x25, 0x71, 0xE9, 0x24),
    }
}

pub fn pill_shadow() -> Shadow {
    Shadow {
        offset: [0, 3],
        blur: 10,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0x1E, 0x29, 0x3B, 0x1A),
    }
}

pub fn hero_shadow() -> Shadow {
    Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0x17, 0x3B, 0x6B, 0x1F),
    }
}

pub fn modal_shadow() -> Shadow {
    Shadow {
        offset: [0, 10],
        blur: 32,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0x0F, 0x17, 0x2A, 0x38),
    }
}

// ---------------------------------------------------------------------------
// Color & Geometry Helpers
// ---------------------------------------------------------------------------

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { ((x as f32) + ((y as f32) - (x as f32)) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

pub fn with_alpha(c: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
}

pub fn sample_gradient(stops: &[(f32, Color32)], t: f32) -> Color32 {
    if stops.is_empty() {
        return Color32::TRANSPARENT;
    }
    let t = t.clamp(0.0, 1.0);
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for win in stops.windows(2) {
        let (t0, c0) = win[0];
        let (t1, c1) = win[1];
        if t <= t1 {
            let span = (t1 - t0).max(1e-5);
            return lerp_color(c0, c1, (t - t0) / span);
        }
    }
    stops.last().unwrap().1
}

fn corner_segments(radius: CornerRadius) -> usize {
    let max_r = radius.nw.max(radius.ne).max(radius.sw).max(radius.se);
    if max_r <= 12 {
        4
    } else {
        6
    }
}

/// Builds clockwise perimeter points of a rounded rectangle.
fn rounded_rect_points(rect: Rect, radius: CornerRadius, segments: usize) -> Vec<Pos2> {
    let half_w = rect.width() * 0.5;
    let half_h = rect.height() * 0.5;
    let max_r = half_w.min(half_h).max(0.0);

    let r_nw = (radius.nw as f32).min(max_r);
    let r_ne = (radius.ne as f32).min(max_r);
    let r_se = (radius.se as f32).min(max_r);
    let r_sw = (radius.sw as f32).min(max_r);

    let mut pts = Vec::with_capacity((segments + 1) * 4);
    let corners = [
        (pos2(rect.left() + r_nw, rect.top() + r_nw), r_nw, std::f32::consts::PI, 1.5 * std::f32::consts::PI),
        (pos2(rect.right() - r_ne, rect.top() + r_ne), r_ne, 1.5 * std::f32::consts::PI, 2.0 * std::f32::consts::PI),
        (pos2(rect.right() - r_se, rect.bottom() - r_se), r_se, 0.0, 0.5 * std::f32::consts::PI),
        (pos2(rect.left() + r_sw, rect.bottom() - r_sw), r_sw, 0.5 * std::f32::consts::PI, std::f32::consts::PI),
    ];

    for (center, r, a0, a1) in corners {
        if r <= 0.25 {
            pts.push(center);
            continue;
        }
        for i in 0..=segments {
            let t = i as f32 / segments as f32;
            let ang = a0 + (a1 - a0) * t;
            pts.push(pos2(center.x + r * ang.cos(), center.y + r * ang.sin()));
        }
    }
    pts
}

fn rounded_rect_y_bounds(rect: Rect, radius: CornerRadius, x: f32) -> (f32, f32) {
    let half_w = rect.width() * 0.5;
    let half_h = rect.height() * 0.5;
    let max_r = half_w.min(half_h).max(0.0);
    let r_nw = (radius.nw as f32).min(max_r);
    let r_ne = (radius.ne as f32).min(max_r);
    let r_se = (radius.se as f32).min(max_r);
    let r_sw = (radius.sw as f32).min(max_r);

    let mut top_y = rect.top();
    if x < rect.left() + r_nw && r_nw > 0.25 {
        let dx = (rect.left() + r_nw) - x;
        let dy = (r_nw * r_nw - dx * dx).max(0.0).sqrt();
        top_y = rect.top() + r_nw - dy;
    } else if x > rect.right() - r_ne && r_ne > 0.25 {
        let dx = x - (rect.right() - r_ne);
        let dy = (r_ne * r_ne - dx * dx).max(0.0).sqrt();
        top_y = rect.top() + r_ne - dy;
    }

    let mut bot_y = rect.bottom();
    if x < rect.left() + r_sw && r_sw > 0.25 {
        let dx = (rect.left() + r_sw) - x;
        let dy = (r_sw * r_sw - dx * dx).max(0.0).sqrt();
        bot_y = rect.bottom() - r_sw + dy;
    } else if x > rect.right() - r_se && r_se > 0.25 {
        let dx = x - (rect.right() - r_se);
        let dy = (r_se * r_se - dx * dx).max(0.0).sqrt();
        bot_y = rect.bottom() - r_se + dy;
    }

    (top_y, bot_y)
}

/// Smooth vertical gradient inside an exact rounded rectangle using vertex-colored mesh.
pub fn paint_rounded_rect_gradient(
    painter: &Painter,
    rect: Rect,
    radius: CornerRadius,
    top: Color32,
    bottom: Color32,
) {
    if rect.width() <= 0.5 || rect.height() <= 0.5 {
        return;
    }
    let pts = rounded_rect_points(rect, radius, corner_segments(radius));
    if pts.len() < 3 {
        return;
    }
    let h = rect.height().max(1.0);
    let mut mesh = Mesh::default();
    let center = rect.center();
    mesh.colored_vertex(center, lerp_color(top, bottom, 0.5));
    for p in &pts {
        let t = (p.y - rect.top()) / h;
        mesh.colored_vertex(*p, lerp_color(top, bottom, t));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + ((i + 1) % n));
    }
    painter.add(Shape::mesh(mesh));
}

pub fn paint_v_gradient(
    painter: &Painter,
    rect: Rect,
    radius: CornerRadius,
    top: Color32,
    bottom: Color32,
) {
    paint_rounded_rect_gradient(painter, rect, radius, top, bottom);
}

/// Smooth horizontal gradient inside an exact rounded rectangle.
pub fn paint_h_gradient(
    painter: &Painter,
    rect: Rect,
    radius: CornerRadius,
    left: Color32,
    right: Color32,
) {
    if rect.width() <= 0.5 || rect.height() <= 0.5 {
        return;
    }
    let pts = rounded_rect_points(rect, radius, corner_segments(radius));
    if pts.len() < 3 {
        return;
    }
    let w = rect.width().max(1.0);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.center(), lerp_color(left, right, 0.5));
    for p in &pts {
        let t = (p.x - rect.left()) / w;
        mesh.colored_vertex(*p, lerp_color(left, right, t));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + ((i + 1) % n));
    }
    painter.add(Shape::mesh(mesh));
}

/// Multi-stop smooth horizontal gradient clipped to rounded corners (ideal for banner scrims).
pub fn paint_h_gradient_stops(
    painter: &Painter,
    rect: Rect,
    radius: CornerRadius,
    stops: &[(f32, Color32)],
) {
    if rect.width() <= 0.5 || rect.height() <= 0.5 || stops.is_empty() {
        return;
    }
    let max_r = (radius.nw.max(radius.ne).max(radius.sw).max(radius.se) as f32)
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5);

    let mut xs: Vec<f32> = Vec::with_capacity(48);
    xs.push(rect.left());
    xs.push(rect.right());
    for &(t, _) in stops {
        xs.push(rect.left() + rect.width() * t.clamp(0.0, 1.0));
    }
    if max_r > 0.25 {
        for i in 1..8 {
            let f = i as f32 / 8.0;
            xs.push(rect.left() + max_r * f);
            xs.push(rect.right() - max_r * f);
        }
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    xs.dedup_by(|a, b| (*a - *b).abs() < 0.25);

    let mut mesh = Mesh::default();
    let w = rect.width().max(1.0);
    for &x in &xs {
        let (y0, y1) = rounded_rect_y_bounds(rect, radius, x);
        let t = (x - rect.left()) / w;
        let col = sample_gradient(stops, t);
        mesh.colored_vertex(pos2(x, y0), col);
        mesh.colored_vertex(pos2(x, y1), col);
    }
    for i in 0..(xs.len().saturating_sub(1)) {
        let base = (i * 2) as u32;
        mesh.add_triangle(base, base + 2, base + 3);
        mesh.add_triangle(base, base + 3, base + 1);
    }
    painter.add(Shape::mesh(mesh));
}

/// Paints a sleek rounded progress bar with gradient fill and optional shimmer sweep.
pub fn paint_progress_bar(
    painter: &Painter,
    rect: Rect,
    progress: f32,
    indeterminate: bool,
    now_sec: f64,
) {
    let r = CornerRadius::same((rect.height() * 0.5).ceil().clamp(2.0, 12.0) as u8);
    painter.rect_filled(rect, r, PROGRESS_TRACK);

    if indeterminate {
        let seg_w = (rect.width() * 0.34).max(28.0);
        let travel = rect.width() + seg_w;
        let phase = ((now_sec * 0.85) % 1.0) as f32;
        let left = (rect.left() - seg_w + travel * phase).max(rect.left());
        let right = (rect.left() + travel * phase).min(rect.right());
        if right > left + 1.0 {
            let fill = Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
            paint_h_gradient_stops(
                painter,
                fill,
                r,
                &[
                    (0.0, PROGRESS_LEFT),
                    (0.5, PROGRESS_SHIMMER),
                    (1.0, PROGRESS_RIGHT),
                ],
            );
        }
    } else {
        let p = progress.clamp(0.0, 1.0);
        if p > 0.005 {
            let fill_w = (rect.width() * p).max(rect.height().min(rect.width()));
            let fill = Rect::from_min_size(rect.min, vec2(fill_w.min(rect.width()), rect.height()));
            paint_h_gradient(painter, fill, r, PROGRESS_LEFT, PROGRESS_RIGHT);
        }
    }
}

/// Computes aspect-fill UV crop with smooth hover zoom and horizontal anchor bias (`0.0` left, `0.5` center, `1.0` right).
pub fn cover_uv(tex_size: Vec2, target_size: Vec2, zoom: f32, right_bias: f32) -> Rect {
    if tex_size.x <= 0.0 || tex_size.y <= 0.0 || target_size.x <= 0.0 || target_size.y <= 0.0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let tex_aspect = tex_size.x / tex_size.y;
    let dst_aspect = target_size.x / target_size.y;
    let z = zoom.max(1.0);

    let (mut u_span, mut v_span) = if tex_aspect > dst_aspect {
        (dst_aspect / tex_aspect, 1.0)
    } else {
        (1.0, tex_aspect / dst_aspect)
    };
    u_span /= z;
    v_span /= z;

    let bias = right_bias.clamp(0.0, 1.0);
    let u0 = (1.0 - u_span) * bias;
    let v0 = (1.0 - v_span) * 0.5;
    Rect::from_min_max(pos2(u0, v0), pos2(u0 + u_span, v0 + v_span))
}

/// Aspect-fill rounded image painted directly via `egui::Image::paint_at`.
pub fn draw_cover_image(
    ui: &mut Ui,
    rect: Rect,
    tex: &TextureHandle,
    corner_radius: CornerRadius,
    zoom: f32,
    right_bias: f32,
) {
    let uv = cover_uv(tex.size_vec2(), rect.size(), zoom, right_bias);
    egui::Image::from_texture((tex.id(), rect.size()))
        .uv(uv)
        .corner_radius(corner_radius)
        .paint_at(ui, rect);
}

/// Aspect-fill rounded textured mesh painted directly onto a `Painter`.
pub fn draw_cover_image_painter(
    painter: &Painter,
    rect: Rect,
    tex: &TextureHandle,
    corner_radius: CornerRadius,
    zoom: f32,
    right_bias: f32,
    tint: Color32,
) {
    if rect.width() <= 0.5 || rect.height() <= 0.5 {
        return;
    }
    let uv = cover_uv(tex.size_vec2(), rect.size(), zoom, right_bias);
    let pts = rounded_rect_points(rect, corner_radius, corner_segments(corner_radius));
    if pts.len() < 3 {
        return;
    }
    let map_uv = |p: Pos2| -> Pos2 {
        let tx = ((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        let ty = ((p.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
        pos2(
            uv.left() + uv.width() * tx,
            uv.top() + uv.height() * ty,
        )
    };
    let mut mesh = Mesh::with_texture(tex.id());
    let center = rect.center();
    mesh.vertices.push(Vertex {
        pos: center,
        uv: map_uv(center),
        color: tint,
    });
    for &p in &pts {
        mesh.vertices.push(Vertex {
            pos: p,
            uv: map_uv(p),
            color: tint,
        });
    }
    let n = pts.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + ((i + 1) % n));
    }
    painter.add(Shape::mesh(mesh));
}

pub fn draw_subtle_shadow(painter: &Painter, rect: Rect, radius: CornerRadius, shadow: Shadow) {
    let shape = shadow.as_shape(rect, radius);
    painter.add(shape);
}

pub fn stroke_inside(painter: &Painter, rect: Rect, radius: CornerRadius, stroke: Stroke) {
    painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
}

// ---------------------------------------------------------------------------
// Crisp Geometric Vector Icons (zero missing glyphs, zero OS emoji mismatch)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiIcon {
    Home,
    Compass,
    Box,
    Refresh,
    Users,
    Gear,
    Search,
    Bell,
    Play,
    ChevronDown,
    ChevronRight,
    Download,
    Check,
    ExternalLink,
    Grid,
    List,
    Star,
    Cube,
    Pause,
    Close,
    Folder,
    Trash,
    Warning,
    Plus,
    Copy,
    Edit,
    Upload,
    Clock,
    Info,
    Filter,
    Sort,
    Sliders,
    Minimize,
    Maximize,
    Restore,
    ArrowLeft,
    ArrowRight,
    Activity,
    Layers,
    WifiOff,
}

fn star_points(center: Pos2, outer_r: f32, inner_r: f32) -> Vec<Pos2> {
    let mut pts = Vec::with_capacity(10);
    for i in 0..10 {
        let ang = -std::f32::consts::FRAC_PI_2 + (i as f32) * std::f32::consts::PI / 5.0;
        let r = if i % 2 == 0 { outer_r } else { inner_r };
        pts.push(pos2(center.x + r * ang.cos(), center.y + r * ang.sin()));
    }
    pts
}

pub fn draw_icon(painter: &Painter, center: Pos2, size: f32, icon: UiIcon, color: Color32) {
    let r = size * 0.5;
    let sw = (size * 0.115).clamp(1.2, 2.2);
    let stroke = Stroke::new(sw, color);
    let p = |x: f32, y: f32| pos2(center.x + x * r, center.y + y * r);

    match icon {
        UiIcon::Home => {
            if color == TEXT_INVERSE {
                painter.add(Shape::convex_polygon(
                    vec![p(0.0, -0.78), p(0.78, -0.05), p(-0.78, -0.05)],
                    color,
                    Stroke::NONE,
                ));
                let body = Rect::from_min_max(p(-0.56, -0.08), p(0.56, 0.72));
                painter.rect_filled(body, CornerRadius::same(1), color);
                let door = Rect::from_min_max(p(-0.18, 0.24), p(0.18, 0.74));
                painter.rect_filled(door, CornerRadius::same(1), NAV_ACTIVE_TOP);
            } else {
                let outline = vec![
                    p(-0.76, -0.04),
                    p(0.0, -0.76),
                    p(0.76, -0.04),
                    p(0.56, -0.04),
                    p(0.56, 0.72),
                    p(0.18, 0.72),
                    p(0.18, 0.24),
                    p(-0.18, 0.24),
                    p(-0.18, 0.72),
                    p(-0.56, 0.72),
                    p(-0.56, -0.04),
                ];
                painter.add(Shape::closed_line(outline, stroke));
            }
        }
        UiIcon::Compass => {
            painter.circle_stroke(center, r * 0.78, stroke);
            let needle = vec![p(0.38, -0.38), p(0.12, 0.12), p(-0.38, 0.38), p(-0.12, -0.12)];
            painter.add(Shape::closed_line(needle, Stroke::new(sw * 0.9, color)));
            painter.circle_filled(center, sw * 0.55, color);
        }
        UiIcon::Box => {
            let outline = vec![
                p(0.0, -0.76),
                p(0.70, -0.38),
                p(0.70, 0.38),
                p(0.0, 0.76),
                p(-0.70, 0.38),
                p(-0.70, -0.38),
            ];
            painter.add(Shape::closed_line(outline, stroke));
            painter.line_segment([p(-0.70, -0.38), p(0.0, 0.0)], stroke);
            painter.line_segment([p(0.70, -0.38), p(0.0, 0.0)], stroke);
            painter.line_segment([p(0.0, 0.0), p(0.0, 0.76)], stroke);
        }
        UiIcon::Cube => {
            // Solid shaded isometric blue-styled cube for Browse Mods header
            let light = lerp_color(color, Color32::WHITE, 0.38);
            let dark = lerp_color(color, Color32::from_rgb(0x0B, 0x2F, 0x6B), 0.30);
            let top = vec![p(0.0, -0.82), p(0.76, -0.40), p(0.0, 0.02), p(-0.76, -0.40)];
            let left = vec![p(-0.76, -0.40), p(0.0, 0.02), p(0.0, 0.84), p(-0.76, 0.42)];
            let right = vec![p(0.76, -0.40), p(0.76, 0.42), p(0.0, 0.84), p(0.0, 0.02)];
            painter.add(Shape::convex_polygon(top, light, Stroke::NONE));
            painter.add(Shape::convex_polygon(left, color, Stroke::NONE));
            painter.add(Shape::convex_polygon(right, dark, Stroke::NONE));
            painter.line_segment([p(-0.76, -0.40), p(0.0, 0.02)], Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 90)));
            painter.line_segment([p(0.76, -0.40), p(0.0, 0.02)], Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 90)));
        }
        UiIcon::Refresh => {
            let arc = |a0: f32, a1: f32| -> Vec<Pos2> {
                (0..=10)
                    .map(|i| {
                        let a = a0 + (a1 - a0) * (i as f32 / 10.0);
                        pos2(center.x + r * 0.68 * a.cos(), center.y + r * 0.68 * a.sin())
                    })
                    .collect()
            };
            painter.add(Shape::line(arc(-2.55, -0.35), stroke));
            painter.add(Shape::line(arc(0.6, 2.8), stroke));
            // Arrowheads
            painter.add(Shape::line(vec![p(0.32, -0.58), p(0.66, -0.24), p(0.74, -0.68)], stroke));
            painter.add(Shape::line(vec![p(-0.32, 0.58), p(-0.66, 0.24), p(-0.74, 0.68)], stroke));
        }
        UiIcon::Users => {
            painter.circle_stroke(p(-0.22, -0.34), r * 0.27, stroke);
            let a1: Vec<Pos2> = (0..=8)
                .map(|i| {
                    let t = std::f32::consts::PI + std::f32::consts::PI * (i as f32 / 8.0);
                    p(-0.22 + 0.48 * t.cos(), 0.56 + 0.42 * t.sin())
                })
                .collect();
            painter.add(Shape::line(a1, stroke));
            painter.circle_stroke(p(0.38, -0.26), r * 0.21, stroke);
            let a2: Vec<Pos2> = (0..=6)
                .map(|i| {
                    let t = -std::f32::consts::FRAC_PI_2 + 1.35 * (i as f32 / 6.0);
                    p(0.38 + 0.40 * t.cos(), 0.56 + 0.36 * t.sin())
                })
                .collect();
            painter.add(Shape::line(a2, stroke));
        }
        UiIcon::Gear => {
            for i in 0..8 {
                let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                let p0 = pos2(center.x + r * 0.54 * ang.cos(), center.y + r * 0.54 * ang.sin());
                let p1 = pos2(center.x + r * 0.84 * ang.cos(), center.y + r * 0.84 * ang.sin());
                painter.line_segment([p0, p1], Stroke::new(sw * 1.45, color));
            }
            painter.circle_stroke(center, r * 0.52, Stroke::new(sw * 1.15, color));
            painter.circle_stroke(center, r * 0.22, Stroke::new(sw * 0.9, color));
        }
        UiIcon::Search => {
            painter.circle_stroke(p(-0.14, -0.14), r * 0.52, stroke);
            painter.line_segment([p(0.24, 0.24), p(0.74, 0.74)], Stroke::new(sw * 1.15, color));
        }
        UiIcon::Bell => {
            let body = vec![
                p(-0.56, 0.34),
                p(-0.44, 0.08),
                p(-0.42, -0.28),
                p(-0.22, -0.60),
                p(0.0, -0.66),
                p(0.22, -0.60),
                p(0.42, -0.28),
                p(0.44, 0.08),
                p(0.56, 0.34),
            ];
            painter.add(Shape::closed_line(body, stroke));
            painter.line_segment([p(-0.66, 0.34), p(0.66, 0.34)], stroke);
            painter.circle_filled(p(0.0, 0.60), sw * 0.65, color);
        }
        UiIcon::Play => {
            let tri = vec![p(-0.42, -0.62), p(0.62, 0.0), p(-0.42, 0.62)];
            painter.add(Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        UiIcon::ChevronDown => {
            painter.add(Shape::line(vec![p(-0.50, -0.22), p(0.0, 0.30), p(0.50, -0.22)], stroke));
        }
        UiIcon::ChevronRight => {
            painter.add(Shape::line(vec![p(-0.22, -0.50), p(0.30, 0.0), p(-0.22, 0.50)], stroke));
        }
        UiIcon::Download => {
            painter.line_segment([p(0.0, -0.66), p(0.0, 0.24)], stroke);
            painter.add(Shape::line(vec![p(-0.38, -0.10), p(0.0, 0.28), p(0.38, -0.10)], stroke));
            painter.add(Shape::line(vec![p(-0.62, 0.36), p(-0.62, 0.64), p(0.62, 0.64), p(0.62, 0.36)], stroke));
        }
        UiIcon::Upload => {
            painter.line_segment([p(0.0, 0.28), p(0.0, -0.62)], stroke);
            painter.add(Shape::line(vec![p(-0.38, -0.24), p(0.0, -0.62), p(0.38, -0.24)], stroke));
            painter.add(Shape::line(vec![p(-0.62, 0.36), p(-0.62, 0.64), p(0.62, 0.64), p(0.62, 0.36)], stroke));
        }
        UiIcon::Check => {
            painter.add(Shape::line(vec![p(-0.58, 0.02), p(-0.16, 0.46), p(0.62, -0.44)], Stroke::new(sw * 1.25, color)));
        }
        UiIcon::ExternalLink => {
            painter.add(Shape::line(vec![p(-0.10, -0.58), p(-0.64, -0.58), p(-0.64, 0.64), p(0.58, 0.64), p(0.58, 0.10)], stroke));
            painter.line_segment([p(-0.10, 0.10), p(0.64, -0.64)], stroke);
            painter.add(Shape::line(vec![p(0.18, -0.64), p(0.64, -0.64), p(0.64, -0.18)], stroke));
        }
        UiIcon::Grid => {
            for (x, y) in [(-0.62, -0.62), (0.14, -0.62), (-0.62, 0.14), (0.14, 0.14)] {
                painter.rect_filled(Rect::from_min_max(p(x, y), p(x + 0.48, y + 0.48)), CornerRadius::same(1), color);
            }
        }
        UiIcon::List => {
            for y in [-0.46, 0.0, 0.46] {
                painter.circle_filled(p(-0.56, y), sw * 0.55, color);
                painter.line_segment([p(-0.24, y), p(0.68, y)], stroke);
            }
        }
        UiIcon::Star => {
            let outer = star_points(center, r * 0.84, r * 0.37);
            // Triangulate from center since star is star-shaped around center
            let mut mesh = Mesh::default();
            mesh.colored_vertex(center, color);
            for pt in &outer {
                mesh.colored_vertex(*pt, color);
            }
            for i in 0..10u32 {
                mesh.add_triangle(0, 1 + i, 1 + ((i + 1) % 10));
            }
            painter.add(Shape::mesh(mesh));
        }
        UiIcon::Pause => {
            let w = r * 0.28;
            let h = r * 1.04;
            painter.rect_filled(Rect::from_center_size(p(-0.28, 0.0), vec2(w, h)), CornerRadius::same(1), color);
            painter.rect_filled(Rect::from_center_size(p(0.28, 0.0), vec2(w, h)), CornerRadius::same(1), color);
        }
        UiIcon::Close => {
            painter.line_segment([p(-0.46, -0.46), p(0.46, 0.46)], stroke);
            painter.line_segment([p(0.46, -0.46), p(-0.46, 0.46)], stroke);
        }
        UiIcon::Folder => {
            let pts = vec![
                p(-0.74, -0.52),
                p(-0.18, -0.52),
                p(-0.02, -0.32),
                p(0.74, -0.32),
                p(0.74, 0.58),
                p(-0.74, 0.58),
            ];
            painter.add(Shape::closed_line(pts, stroke));
        }
        UiIcon::Trash => {
            painter.line_segment([p(-0.62, -0.42), p(0.62, -0.42)], stroke);
            painter.add(Shape::line(vec![p(-0.26, -0.42), p(-0.26, -0.66), p(0.26, -0.66), p(0.26, -0.42)], stroke));
            painter.add(Shape::line(vec![p(-0.46, -0.42), p(-0.38, 0.66), p(0.38, 0.66), p(0.46, -0.42)], stroke));
            painter.line_segment([p(-0.16, -0.14), p(-0.14, 0.40)], stroke);
            painter.line_segment([p(0.16, -0.14), p(0.14, 0.40)], stroke);
        }
        UiIcon::Warning => {
            let tri = vec![p(0.0, -0.72), p(0.74, 0.62), p(-0.74, 0.62)];
            painter.add(Shape::closed_line(tri, stroke));
            painter.line_segment([p(0.0, -0.22), p(0.0, 0.18)], stroke);
            painter.circle_filled(p(0.0, 0.40), sw * 0.55, color);
        }
        UiIcon::Plus => {
            painter.line_segment([p(-0.56, 0.0), p(0.56, 0.0)], stroke);
            painter.line_segment([p(0.0, -0.56), p(0.0, 0.56)], stroke);
        }
        UiIcon::Copy => {
            painter.rect_stroke(Rect::from_min_max(p(-0.24, -0.56), p(0.62, 0.34)), CornerRadius::same(2), stroke, StrokeKind::Middle);
            painter.add(Shape::line(vec![p(-0.62, -0.18), p(-0.62, 0.62), p(0.18, 0.62)], stroke));
            painter.line_segment([p(-0.62, -0.18), p(-0.24, -0.18)], stroke);
            painter.line_segment([p(0.18, 0.62), p(0.18, 0.34)], stroke);
        }
        UiIcon::Edit => {
            let pts = vec![p(-0.60, 0.60), p(-0.46, 0.18), p(0.32, -0.60), p(0.62, -0.30), p(-0.16, 0.48)];
            painter.add(Shape::closed_line(pts, stroke));
        }
        UiIcon::Clock => {
            painter.circle_stroke(center, r * 0.72, stroke);
            painter.add(Shape::line(vec![p(0.0, -0.40), p(0.0, 0.04), p(0.30, 0.22)], stroke));
        }
        UiIcon::Info => {
            painter.circle_stroke(center, r * 0.72, stroke);
            painter.circle_filled(p(0.0, -0.32), sw * 0.55, color);
            painter.line_segment([p(0.0, -0.02), p(0.0, 0.38)], stroke);
        }
        UiIcon::Filter => {
            let pts = vec![
                p(-0.68, -0.54),
                p(0.68, -0.54),
                p(0.16, 0.06),
                p(0.16, 0.62),
                p(-0.16, 0.44),
                p(-0.16, 0.06),
            ];
            painter.add(Shape::closed_line(pts, stroke));
        }
        UiIcon::Sort => {
            painter.line_segment([p(-0.34, -0.56), p(-0.34, 0.56)], stroke);
            painter.add(Shape::line(vec![p(-0.62, -0.26), p(-0.34, -0.56), p(-0.06, -0.26)], stroke));
            painter.line_segment([p(0.34, -0.56), p(0.34, 0.56)], stroke);
            painter.add(Shape::line(vec![p(0.06, 0.26), p(0.34, 0.56), p(0.62, 0.26)], stroke));
        }
        UiIcon::Sliders => {
            for (y, xk) in [(-0.44, -0.18), (0.0, 0.28), (0.44, -0.30)] {
                painter.line_segment([p(-0.66, y), p(0.66, y)], stroke);
                painter.circle_filled(p(xk, y), r * 0.18, CARD_BG);
                painter.circle_stroke(p(xk, y), r * 0.18, stroke);
            }
        }
        UiIcon::Minimize => {
            painter.line_segment([p(-0.56, 0.05), p(0.56, 0.05)], Stroke::new(sw.min(1.5), color));
        }
        UiIcon::Maximize => {
            painter.rect_stroke(Rect::from_min_max(p(-0.52, -0.52), p(0.52, 0.52)), CornerRadius::same(1), Stroke::new(sw.min(1.5), color), StrokeKind::Middle);
        }
        UiIcon::Restore => {
            let s = Stroke::new(sw.min(1.4), color);
            painter.rect_stroke(Rect::from_min_max(p(-0.56, -0.24), p(0.28, 0.60)), CornerRadius::same(1), s, StrokeKind::Middle);
            painter.add(Shape::line(vec![p(-0.26, -0.24), p(-0.26, -0.58), p(0.58, -0.58), p(0.58, 0.26), p(0.28, 0.26)], s));
        }
        UiIcon::ArrowLeft => {
            painter.line_segment([p(0.58, 0.0), p(-0.54, 0.0)], stroke);
            painter.add(Shape::line(vec![p(-0.14, -0.44), p(-0.58, 0.0), p(-0.14, 0.44)], stroke));
        }
        UiIcon::ArrowRight => {
            painter.line_segment([p(-0.58, 0.0), p(0.54, 0.0)], stroke);
            painter.add(Shape::line(vec![p(0.14, -0.44), p(0.58, 0.0), p(0.14, 0.44)], stroke));
        }
        UiIcon::Activity => {
            painter.add(Shape::line(
                vec![
                    p(-0.76, 0.06),
                    p(-0.36, 0.06),
                    p(-0.14, -0.56),
                    p(0.16, 0.58),
                    p(0.38, 0.06),
                    p(0.76, 0.06),
                ],
                stroke,
            ));
        }
        UiIcon::Layers => {
            let top = vec![p(0.0, -0.68), p(0.72, -0.28), p(0.0, 0.12), p(-0.72, -0.28)];
            painter.add(Shape::closed_line(top, stroke));
            painter.add(Shape::line(vec![p(-0.72, 0.10), p(0.0, 0.48), p(0.72, 0.10)], stroke));
            painter.add(Shape::line(vec![p(-0.72, 0.42), p(0.0, 0.78), p(0.72, 0.42)], stroke));
        }
        UiIcon::WifiOff => {
            let arc = |rad: f32| -> Vec<Pos2> {
                (0..=8)
                    .map(|i| {
                        let a = -2.35 + 1.56 * (i as f32 / 8.0);
                        pos2(center.x + r * rad * a.cos(), center.y + r * (0.48 + rad * a.sin()))
                    })
                    .collect()
            };
            painter.add(Shape::line(arc(0.95), stroke));
            painter.add(Shape::line(arc(0.56), stroke));
            painter.circle_filled(p(0.0, 0.52), sw * 0.65, color);
            painter.line_segment([p(-0.62, -0.62), p(0.62, 0.62)], stroke);
        }
    }
}

pub fn format_download_badge_icon() -> UiIcon {
    UiIcon::Download
}

// Unused import suppression helper for `Vec2`
#[allow(dead_code)]
fn _keep(_: Pos2, _: Vec2, _: Stroke) {}
