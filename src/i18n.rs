//! CPUI official Fluent (`.ftl`) internationalization setup for blm-rs.
//!
//! Follows <https://cpui.io/zh-cn/guides/i18n/>:
//! - Built-in locales (`locales/en-US/app.ftl` source + `locales/zh-CN/app.ftl`) are embedded
//!   at compile time via `include_str!` into [`cpui::i18n::Translations`].
//! - All application layers use `cpui::t!(...)` directly (zero-allocation `Message` in UI widgets,
//!   `.to_string()` for toasts/menus/dialogs).
//! - Switching language uses `ui.set_language(tag)` to update both app text and CPUI framework
//!   text across all windows in one call.
//! - Completeness, syntax, and variable parity are verified in `cargo test` via
//!   `Translations::check()`.

use cpui::i18n::{Message, Translations};
use cpui::{Locale, t};
use serde::{Deserialize, Serialize};

use crate::models::{AudioQuality, RepeatMode, ThemePreset};

const EN_US_FTL: &str = include_str!("../locales/en-US/app.ftl");
const ZH_CN_FTL: &str = include_str!("../locales/zh-CN/app.ftl");

/// Builds the official CPUI Fluent [`Translations`] bundle (`en-US` source + `zh-CN`).
#[must_use]
pub fn translations() -> Translations {
    Translations::new()
        .add("en-US", EN_US_FTL)
        .add("zh-CN", ZH_CN_FTL)
}

/// Installs the compiled Fluent translations into CPUI and applies the saved preference.
pub fn install(pref: &AppLanguage) {
    translations().install();
    cpui::i18n::set_language(pref.resolve_code());
}

/// Persisted language preference.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum AppLanguage {
    #[default]
    System,
    ZhCn,
    EnUs,
    /// Preserved for backward-compatible deserialization of older `settings.json` files.
    Custom(String),
}

impl AppLanguage {
    /// Normalizes legacy `Custom(...)` variants to canonical enum variants.
    ///
    /// Unknown tags fall back to `System`.
    #[must_use]
    pub fn normalize(&self) -> Self {
        match self {
            Self::Custom(tag) if tag.to_ascii_lowercase().starts_with("zh") => Self::ZhCn,
            Self::Custom(tag) if tag.to_ascii_lowercase().starts_with("en") => Self::EnUs,
            Self::Custom(_) => Self::System,
            other => other.clone(),
        }
    }

    /// Returns an explicit BCP-47 tag if the user overrode system auto-detection.
    pub fn explicit_tag(&self) -> Option<&'static str> {
        match self.normalize() {
            Self::ZhCn => Some("zh-CN"),
            Self::EnUs => Some("en-US"),
            Self::System | Self::Custom(_) => None,
        }
    }

    #[must_use]
    pub fn resolve_code(&self) -> &'static str {
        if let Some(tag) = self.explicit_tag() {
            return tag;
        }
        resolve_system_code(&cpui::preferred_languages())
    }

    #[must_use]
    pub fn to_cpui_locale(&self) -> Locale {
        let code = self.resolve_code();
        Locale::for_language(code).unwrap_or_else(|| {
            if code.starts_with("zh") {
                Locale::zh_cn()
            } else {
                Locale::en()
            }
        })
    }
}

fn resolve_system_code(langs: &[String]) -> &'static str {
    for tag in langs {
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("zh") {
            return "zh-CN";
        }
        if lower.starts_with("en") {
            return "en-US";
        }
    }
    if langs.is_empty() { "zh-CN" } else { "en-US" }
}

/// Returns the native display label for an installed BCP-47 language tag (never translated).
fn native_language_name(tag: &str) -> &str {
    match tag {
        "zh-CN" => "简体中文",
        "en-US" => "English",
        other => other,
    }
}

/// Returns the language choices shown in Settings, built from `cpui::i18n::languages()`.
#[must_use]
pub fn available_languages() -> Vec<(AppLanguage, String)> {
    let mut opts = vec![(AppLanguage::System, t!("lang-system").to_string())];
    for tag in cpui::i18n::languages() {
        let pref = match tag.as_str() {
            "zh-CN" => AppLanguage::ZhCn,
            "en-US" => AppLanguage::EnUs,
            _ => continue,
        };
        opts.push((pref, native_language_name(&tag).to_string()));
    }
    opts
}

/// Zero-allocation Fluent message for a [`ThemePreset`].
#[must_use]
pub fn theme_preset_msg(preset: ThemePreset) -> Message<'static> {
    match preset {
        ThemePreset::Classic => t!("theme-preset-classic"),
        ThemePreset::Monochrome => t!("theme-preset-monochrome"),
        ThemePreset::Emerald => t!("theme-preset-emerald"),
        ThemePreset::Amber => t!("theme-preset-amber"),
        ThemePreset::Violet => t!("theme-preset-violet"),
        ThemePreset::BiliPink => t!("theme-preset-bili-pink"),
    }
}

/// Zero-allocation Fluent message for an [`AudioQuality`].
#[must_use]
pub fn audio_quality_msg(quality: AudioQuality) -> Message<'static> {
    match quality {
        AudioQuality::Highest => t!("quality-highest"),
        AudioQuality::High => t!("quality-high"),
        AudioQuality::Standard => t!("quality-standard"),
        AudioQuality::Low => t!("quality-low"),
    }
}

/// Zero-allocation Fluent message for a [`RepeatMode`].
#[must_use]
pub fn repeat_mode_msg(mode: RepeatMode) -> Message<'static> {
    match mode {
        RepeatMode::ListLoop => t!("repeat-list-loop"),
        RepeatMode::SingleLoop => t!("repeat-single-loop"),
        RepeatMode::Shuffle => t!("repeat-shuffle"),
        RepeatMode::Sequential => t!("repeat-sequential"),
    }
}

/// Zero-allocation Fluent message for an equalizer preset index.
#[must_use]
pub fn eq_preset_msg(idx: usize) -> Message<'static> {
    match idx {
        0 => t!("eq-preset-0"),
        1 => t!("eq-preset-1"),
        2 => t!("eq-preset-2"),
        3 => t!("eq-preset-3"),
        4 => t!("eq-preset-4"),
        5 => t!("eq-preset-5"),
        6 => t!("eq-preset-6"),
        _ => t!("eq-preset-0"),
    }
}

/// Localized play-count message (`12.3万 播放` / `123.4K plays`) using pre-resolved `zh`.
#[must_use]
pub fn play_count_msg(count: u64, zh: bool) -> Message<'static> {
    if zh {
        if count >= 99_995_000 {
            t!(
                "play-count",
                unit = "yi",
                value = format!("{:.1}", count as f64 / 100_000_000.0),
                count = count as i64
            )
        } else if count >= 10_000 {
            t!(
                "play-count",
                unit = "wan",
                value = format!("{:.1}", count as f64 / 10_000.0),
                count = count as i64
            )
        } else {
            t!(
                "play-count",
                unit = "exact",
                value = "",
                count = count as i64
            )
        }
    } else if count >= 999_950 {
        t!(
            "play-count",
            unit = "million",
            value = format!("{:.1}", count as f64 / 1_000_000.0),
            count = count as i64
        )
    } else if count >= 1_000 {
        t!(
            "play-count",
            unit = "thousand",
            value = format!("{:.1}", count as f64 / 1_000.0),
            count = count as i64
        )
    } else {
        t!(
            "play-count",
            unit = "exact",
            value = "",
            count = count as i64
        )
    }
}

#[cfg(test)]
pub(crate) static GLOBAL_LANG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translations_are_complete() {
        assert_eq!(translations().check(), Vec::<String>::new());
    }

    #[test]
    fn test_resolve_system_code_skips_unsupported_preferences() {
        let langs = vec!["ja-JP".to_string(), "zh-CN".to_string()];
        assert_eq!(resolve_system_code(&langs), "zh-CN");
        let langs = vec!["fr-FR".to_string(), "en-GB".to_string()];
        assert_eq!(resolve_system_code(&langs), "en-US");
        assert_eq!(resolve_system_code(&[]), "zh-CN");
    }

    #[test]
    fn test_fluent_lookup_plurals_and_switching() {
        let _guard = GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        translations().install();

        assert!(cpui::i18n::set_language("zh-CN"));
        assert_eq!(t!("nav-discover").to_string(), "发现音乐");
        assert_eq!(t!("playlists-track-count", count = 1).to_string(), "1 首");

        assert!(cpui::i18n::set_language("en-US"));
        assert_eq!(t!("nav-discover").to_string(), "Discover");
        assert_eq!(
            t!("search-title-results", query = "YOASOBI").to_string(),
            "Results for \"YOASOBI\""
        );
        assert_eq!(
            t!("playlists-track-count", count = 1).to_string(),
            "1 track"
        );
        assert_eq!(
            t!("playlists-track-count", count = 5).to_string(),
            "5 tracks"
        );
        assert!(available_languages().len() >= 3);
    }

    #[test]
    fn test_play_count_formatting() {
        let _guard = GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        translations().install();

        assert!(cpui::i18n::set_language("zh-CN"));
        assert_eq!(play_count_msg(999, true).to_string(), "999 播放");
        assert_eq!(play_count_msg(123_400, true).to_string(), "12.3万 播放");
        assert_eq!(play_count_msg(150_000_000, true).to_string(), "1.5亿 播放");
        assert_eq!(play_count_msg(99_995_000, true).to_string(), "1.0亿 播放");

        assert!(cpui::i18n::set_language("en-US"));
        assert_eq!(play_count_msg(999, false).to_string(), "999 plays");
        assert_eq!(play_count_msg(1, false).to_string(), "1 play");
        assert_eq!(play_count_msg(12_300, false).to_string(), "12.3K plays");
        assert_eq!(play_count_msg(2_500_000, false).to_string(), "2.5M plays");
        assert_eq!(play_count_msg(999_950, false).to_string(), "1.0M plays");
    }

    #[test]
    fn test_app_language_normalize_legacy_tags() {
        assert_eq!(
            AppLanguage::Custom("zh".to_string()).normalize(),
            AppLanguage::ZhCn
        );
        assert_eq!(
            AppLanguage::Custom("zh-CN".to_string()).normalize(),
            AppLanguage::ZhCn
        );
        assert_eq!(
            AppLanguage::Custom("en".to_string()).normalize(),
            AppLanguage::EnUs
        );
        assert_eq!(
            AppLanguage::Custom("fr-FR".to_string()).normalize(),
            AppLanguage::System
        );
        assert_eq!(AppLanguage::System.normalize(), AppLanguage::System);
    }
}
