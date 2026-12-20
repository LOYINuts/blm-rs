//! Centralized CPUI actions and global keyboard shortcut bindings (`Keymap`).

use cpui::i18n::Message;
use cpui::{Keymap, KeymapProblem, Ui, t};

use crate::state::NavTab;
use crate::ui::BlmApp;

cpui::actions! {
    /// Application-wide commands triggered by either bound UI buttons or keyboard shortcuts.
    pub(super) enum AppAction {
        PlayPause = "play_pause",
        PrevTrack = "prev_track",
        NextTrack = "next_track",
        ToggleMute = "toggle_mute",
        CycleRepeat = "cycle_repeat",
        FocusSearch = "focus_search",
        ToggleMini = "toggle_mini",
        ToggleDesktopLyrics = "toggle_desktop_lyrics",
        OpenSettings = "open_settings",
    }
}

pub(super) type ShortcutEntry = (AppAction, fn() -> Message<'static>);

/// Ordered shortcuts displayed with native `ui.kbd(ui.key_for(action))` caps in Settings.
pub(super) const SETTINGS_SHORTCUTS: &[ShortcutEntry] = &[
    (AppAction::PlayPause, || t!("shortcut-play-pause")),
    (AppAction::PrevTrack, || t!("shortcut-prev-track")),
    (AppAction::NextTrack, || t!("shortcut-next-track")),
    (AppAction::ToggleMute, || t!("shortcut-toggle-mute")),
    (AppAction::CycleRepeat, || t!("shortcut-cycle-repeat")),
    (AppAction::FocusSearch, || t!("shortcut-focus-search")),
    (AppAction::ToggleDesktopLyrics, || {
        t!("shortcut-desktop-lyrics")
    }),
    (AppAction::ToggleMini, || t!("shortcut-mini-mode")),
    (AppAction::OpenSettings, || t!("shortcut-settings")),
];

/// Builds the default CPUI [`Keymap`] shared by all application windows.
pub(super) fn default_keymap() -> Keymap {
    Keymap::new()
        .bind("space", AppAction::PlayPause)
        .bind("mod-[", AppAction::PrevTrack)
        .bind("mod-]", AppAction::NextTrack)
        .bind("mod-m", AppAction::ToggleMute)
        .bind("mod-f", AppAction::FocusSearch)
        .bind("mod-l", AppAction::ToggleDesktopLyrics)
        .bind("mod-shift-m", AppAction::ToggleMini)
        .bind("mod-,", AppAction::OpenSettings)
}

/// Applies the user's `action = key, key` overrides on top of the defaults.
pub(super) fn build_keymap(overrides: &str) -> Keymap {
    if overrides.trim().is_empty() {
        default_keymap()
    } else {
        default_keymap().with_overrides::<AppAction>(overrides).0
    }
}

/// Parses `text` into a keymap plus the lines that could not be applied.
pub(super) fn parse_keymap(text: &str) -> (Keymap, Vec<KeymapProblem>) {
    default_keymap().with_overrides::<AppAction>(text)
}

/// Renders the default bindings in the same text format [`parse_keymap`] accepts.
pub(super) fn default_keymap_text() -> &'static str {
    use std::sync::OnceLock;
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| default_keymap().to_text::<AppAction>())
}

impl BlmApp {
    /// Dispatches any [`AppAction`] triggered this frame by keyboard shortcuts or bound buttons.
    pub(super) fn handle_actions(&mut self, ui: &mut Ui<'_>) {
        let modal_open = self.any_modal_open();
        if ui.action(AppAction::PlayPause) && !modal_open {
            self.state.toggle_play_pause();
        }
        if ui.action(AppAction::PrevTrack) && !modal_open {
            self.state.prev_track();
        }
        if ui.action(AppAction::NextTrack) && !modal_open {
            self.state.next_track();
        }
        if ui.action(AppAction::ToggleMute) && !modal_open {
            self.state.toggle_mute();
        }
        if ui.action(AppAction::CycleRepeat) && !modal_open {
            self.state.cycle_repeat_mode();
        }
        if ui.action(AppAction::FocusSearch) && !modal_open {
            if self.mini_mode {
                self.toggle_mini_mode();
            }
            self.state.active_tab = NavTab::Search;
            self.focus_search_pending = true;
        }
        if ui.action(AppAction::ToggleMini) && !modal_open {
            self.toggle_mini_mode();
        }
        if ui.action(AppAction::ToggleDesktopLyrics) && !modal_open {
            self.toggle_desktop_lyrics();
        }
        if ui.action(AppAction::OpenSettings) && !modal_open {
            if self.mini_mode {
                self.toggle_mini_mode();
            }
            self.state.active_tab = NavTab::Settings;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{Action, Shortcut};

    #[test]
    fn keymap_overrides_rebind_and_disable() {
        assert_eq!(
            default_keymap().keys(AppAction::ToggleMute).next(),
            Shortcut::parse("mod-m")
        );

        // A line with no keys disables the action.
        assert_eq!(
            build_keymap("toggle_mute =")
                .keys(AppAction::ToggleMute)
                .next(),
            None
        );

        // A rebound action keeps new keys; untouched actions keep their defaults.
        let rebound = build_keymap("focus_search = mod-k");
        assert_eq!(
            rebound.keys(AppAction::FocusSearch).next(),
            Shortcut::parse("mod-k")
        );
        assert_eq!(
            rebound.keys(AppAction::OpenSettings).next(),
            Shortcut::parse("mod-,")
        );
    }

    #[test]
    fn default_keymap_text_round_trips() {
        let text = default_keymap_text();
        let (parsed, problems) = parse_keymap(text);
        assert!(problems.is_empty(), "unexpected problems: {problems:?}");
        for action in AppAction::all() {
            assert_eq!(
                parsed.keys(*action).collect::<Vec<_>>(),
                default_keymap().keys(*action).collect::<Vec<_>>(),
                "action {:?}",
                action.name()
            );
        }
    }
}
