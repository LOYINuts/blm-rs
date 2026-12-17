//! Theme presets, accent color resolution, embedded application icon loader,
//! and localized system tray menu builder.

use cpui::{BaseColor, Bitmap, Color, FontSpec, IconName, Theme, t};
use cpui_desktop::{TrayItem, TrayMenu};
use std::path::PathBuf;

use crate::models::{RepeatMode, ThemePreset};

const EMBEDDED_ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");

/// Loads the embedded PNG application icon, falling back cleanly if decoding ever fails
/// (per CPUI distribution guidelines: a corrupt icon must never block app startup).
pub fn load_app_icon() -> Option<Bitmap> {
    Bitmap::from_png(EMBEDDED_ICON_PNG).ok()
}

/// Returns the accent color for a given theme preset and dark/light appearance.
pub fn preset_accent(preset: ThemePreset, dark: bool) -> Color {
    match preset {
        ThemePreset::Classic => {
            if dark {
                Color::hex(0x60A5FA)
            } else {
                Color::hex(0x2563EB)
            }
        }
        ThemePreset::Monochrome => {
            if dark {
                Color::hex(0xE4E4E7)
            } else {
                Color::hex(0x18181B)
            }
        }
        ThemePreset::Emerald => {
            if dark {
                Color::hex(0x34D399)
            } else {
                Color::hex(0x059669)
            }
        }
        ThemePreset::Amber => {
            if dark {
                Color::hex(0xFBBF24)
            } else {
                Color::hex(0xD97706)
            }
        }
        ThemePreset::Violet => {
            if dark {
                Color::hex(0xA78BFA)
            } else {
                Color::hex(0x7C3AED)
            }
        }
        ThemePreset::BiliPink => Color::hex(0xFB7299),
    }
}

/// Returns the neutral gray scale base color paired with each theme preset.
pub fn preset_base_color(preset: ThemePreset) -> BaseColor {
    match preset {
        ThemePreset::Classic | ThemePreset::BiliPink => BaseColor::Zinc,
        ThemePreset::Monochrome => BaseColor::Neutral,
        ThemePreset::Emerald | ThemePreset::Violet => BaseColor::Slate,
        ThemePreset::Amber => BaseColor::Stone,
    }
}

/// Shared hover tint for list cards and selectable sidebar items.
pub fn hover_bg(theme: &Theme) -> Color {
    theme.surface.mix(theme.muted, 0.55)
}

/// Builds matching `(light, dark)` CPUI themes for the given preset.
pub fn build_themes(preset: ThemePreset) -> (Theme, Theme) {
    let base = preset_base_color(preset);
    let light = Theme::light()
        .with_base_color(base)
        .with_accent(preset_accent(preset, false))
        .with_radius(8.0);
    let dark = Theme::dark()
        .with_base_color(base)
        .with_accent(preset_accent(preset, true))
        .with_radius(8.0);
    (light, dark)
}

/// Returns a distinct CPUI built-in icon for each playback repeat mode.
pub fn repeat_mode_icon(mode: RepeatMode) -> IconName {
    match mode {
        RepeatMode::ListLoop | RepeatMode::SingleLoop => IconName::Repeat,
        RepeatMode::Shuffle => IconName::Shuffle,
        RepeatMode::Sequential => IconName::ListOrdered,
    }
}

/// Builds a [`FontSpec`] from a user-configured font family name or `.ttf`/`.otf`/`.ttc` file path.
pub fn parse_font_spec(raw: &str) -> Option<FontSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if path.is_file() {
        Some(FontSpec::Path(path))
    } else {
        Some(FontSpec::Name(trimmed.to_string()))
    }
}

/// Constructs a localized OS system tray context menu with native checked states.
pub fn build_tray_menu(
    window_hidden: bool,
    mini_mode: bool,
    is_playing: bool,
    desktop_lyrics: bool,
    lyrics_locked: bool,
) -> TrayMenu {
    let vis_label = if window_hidden {
        t!("tray-show").to_string()
    } else {
        t!("tray-hide").to_string()
    };
    let mode_label = if mini_mode {
        t!("tray-to-full").to_string()
    } else {
        t!("tray-to-mini").to_string()
    };
    let toggle_label = if is_playing {
        t!("tray-pause").to_string()
    } else {
        t!("tray-play").to_string()
    };
    let lyrics_label = if desktop_lyrics {
        t!("tray-hide-lyrics").to_string()
    } else {
        t!("tray-show-lyrics").to_string()
    };
    let mut menu = TrayMenu::new()
        .item(TrayItem::new("toggle_vis", vis_label))
        .item(TrayItem::new("mini", mode_label).checked(mini_mode))
        .item(TrayItem::new("desktop_lyrics", lyrics_label).checked(desktop_lyrics));
    if desktop_lyrics {
        let lock_label = if lyrics_locked {
            t!("tray-unlock-lyrics").to_string()
        } else {
            t!("tray-lock-lyrics").to_string()
        };
        menu = menu.item(TrayItem::new("lock_lyrics", lock_label).checked(lyrics_locked));
    }
    menu.separator()
        .item(TrayItem::new("toggle", toggle_label))
        .item(TrayItem::new("prev", t!("common-prev").to_string()))
        .item(TrayItem::new("next", t!("common-next").to_string()))
        .separator()
        .item(TrayItem::new("quit", t!("tray-quit").to_string()))
}
