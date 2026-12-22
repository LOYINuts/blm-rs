//! Centralized CPUI actions and global keyboard shortcut bindings (`Keymap`).

use cpui::i18n::Message;
use cpui::{Action, Key, KeyCode, Keymap, Shortcut, Ui, t};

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

/// Actions listed in the Settings keyboard-shortcuts card, in display order.
pub(super) const SETTINGS_ACTIONS: &[AppAction] = &[
    AppAction::PlayPause,
    AppAction::PrevTrack,
    AppAction::NextTrack,
    AppAction::ToggleMute,
    AppAction::CycleRepeat,
    AppAction::FocusSearch,
    AppAction::ToggleDesktopLyrics,
    AppAction::ToggleMini,
    AppAction::OpenSettings,
];

/// Localized label for an action in Settings.
pub(super) fn action_label(action: AppAction) -> Message<'static> {
    match action {
        AppAction::PlayPause => t!("shortcut-play-pause"),
        AppAction::PrevTrack => t!("shortcut-prev-track"),
        AppAction::NextTrack => t!("shortcut-next-track"),
        AppAction::ToggleMute => t!("shortcut-toggle-mute"),
        AppAction::CycleRepeat => t!("shortcut-cycle-repeat"),
        AppAction::FocusSearch => t!("shortcut-focus-search"),
        AppAction::ToggleDesktopLyrics => t!("shortcut-desktop-lyrics"),
        AppAction::ToggleMini => t!("shortcut-mini-mode"),
        AppAction::OpenSettings => t!("shortcut-settings"),
    }
}

/// A recorded shortcut rejected because another action still uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ShortcutConflict {
    /// Action the user tried to assign the shortcut to.
    pub action: AppAction,
    /// The shortcut that is already taken.
    pub shortcut: Shortcut,
    /// Action that currently owns the shortcut.
    pub owner: AppAction,
}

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

/// Returns the default shortcuts of `action` available on this platform.
pub(super) fn default_shortcuts(action: AppAction) -> Vec<Shortcut> {
    default_keymap().keys(action).collect()
}

/// Returns the shortcuts currently bound to `action` under `overrides`.
pub(super) fn action_shortcuts(overrides: &str, action: AppAction) -> Vec<Shortcut> {
    build_keymap(overrides).keys(action).collect()
}

/// Returns the action `shortcut` is currently bound to, if any.
pub(super) fn shortcut_owner(overrides: &str, shortcut: Shortcut) -> Option<AppAction> {
    let keymap = build_keymap(overrides);
    AppAction::all()
        .iter()
        .copied()
        .find(|&action| keymap.keys(action).any(|key| key == shortcut))
}

/// Rewrites `overrides` so `action` binds exactly `shortcuts` (empty disables it), keeping every
/// other action's effective bindings. Only actions that differ from the defaults are written.
pub(super) fn with_action_shortcuts(
    overrides: &str,
    action: AppAction,
    shortcuts: &[Shortcut],
) -> String {
    let keymap = build_keymap(overrides);
    let defaults = default_keymap();
    let mut text = String::new();
    for &candidate in AppAction::all() {
        let keys: Vec<Shortcut> = if candidate == action {
            shortcuts.to_vec()
        } else {
            keymap.keys(candidate).collect()
        };
        let default_keys: Vec<Shortcut> = defaults.keys(candidate).collect();
        if keys == default_keys {
            continue;
        }
        text.push_str(candidate.name());
        text.push_str(" =");
        let mut first = true;
        for key in &keys {
            if let Some(key_text) = key.to_text() {
                text.push_str(if first { " " } else { ", " });
                text.push_str(&key_text);
                first = false;
            }
        }
        text.push('\n');
    }
    text
}

impl BlmApp {
    /// Handles per-action shortcut recording while Settings is open. Returns `true` when capture
    /// mode consumed a key press or cancellation this frame so global action dispatch stays
    /// suppressed for it.
    pub(super) fn handle_shortcut_capture(&mut self, ui: &mut Ui<'_>) -> bool {
        let Some(action) = self.shortcut_capture else {
            return false;
        };
        if self.state.active_tab != NavTab::Settings || self.any_modal_open() {
            self.shortcut_capture = None;
            self.shortcut_conflict = None;
            return false;
        }
        let pressed = ui.input().shortcuts.clone();
        if pressed
            .iter()
            .any(|shortcut| shortcut.key == KeyCode::Named(Key::Escape))
        {
            ui.take_key(Key::Escape);
            self.shortcut_capture = None;
            self.shortcut_conflict = None;
            return true;
        }
        let Some(shortcut) = pressed.into_iter().find(|shortcut| {
            shortcut.key != KeyCode::Named(Key::Escape) && shortcut.to_text().is_some()
        }) else {
            return false;
        };
        // Consume named keys (Space, Enter, Tab, ...) so they do not activate or traverse widgets.
        if let KeyCode::Named(key) = shortcut.key {
            ui.take_key(key);
        }
        let overrides = self.state.persisted.settings.keymap_overrides.clone();
        if let Some(owner) = shortcut_owner(&overrides, shortcut)
            && owner != action
        {
            self.shortcut_conflict = Some(ShortcutConflict {
                action,
                shortcut,
                owner,
            });
            return true;
        }
        let next = with_action_shortcuts(&overrides, action, &[shortcut]);
        self.state.persisted.settings.keymap_overrides = next;
        self.state.save_persisted();
        ui.set_keymap(build_keymap(
            &self.state.persisted.settings.keymap_overrides,
        ));
        self.shortcut_capture = None;
        self.shortcut_conflict = None;
        true
    }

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
    fn with_action_shortcuts_rebinds_disables_and_restores() {
        let rebound_key = Shortcut::parse("mod-k").unwrap();
        let rebound = with_action_shortcuts("", AppAction::ToggleMute, &[rebound_key]);
        assert_eq!(rebound, "toggle_mute = mod-k\n");
        let keymap = build_keymap(&rebound);
        assert_eq!(keymap.keys(AppAction::ToggleMute).next(), Some(rebound_key));
        assert_eq!(
            keymap.keys(AppAction::OpenSettings).next(),
            Shortcut::parse("mod-,")
        );
        assert_eq!(
            shortcut_owner(&rebound, rebound_key),
            Some(AppAction::ToggleMute)
        );
        assert_eq!(
            shortcut_owner(&rebound, Shortcut::parse("mod-f").unwrap()),
            Some(AppAction::FocusSearch)
        );

        let disabled = with_action_shortcuts(&rebound, AppAction::ToggleMute, &[]);
        assert_eq!(disabled, "toggle_mute =\n");
        assert_eq!(
            build_keymap(&disabled).keys(AppAction::ToggleMute).next(),
            None
        );

        let restored = with_action_shortcuts(
            &rebound,
            AppAction::ToggleMute,
            &default_shortcuts(AppAction::ToggleMute),
        );
        assert!(restored.is_empty());
        assert_eq!(
            build_keymap(&restored).keys(AppAction::ToggleMute).next(),
            Shortcut::parse("mod-m")
        );
    }

    #[test]
    fn with_action_shortcuts_keeps_other_overrides() {
        let first = with_action_shortcuts(
            "",
            AppAction::FocusSearch,
            &[Shortcut::parse("mod-k").unwrap()],
        );
        let second = with_action_shortcuts(&first, AppAction::OpenSettings, &[]);
        let keymap = build_keymap(&second);
        assert_eq!(
            keymap.keys(AppAction::FocusSearch).next(),
            Shortcut::parse("mod-k")
        );
        assert_eq!(keymap.keys(AppAction::OpenSettings).next(), None);
        assert_eq!(
            keymap.keys(AppAction::ToggleMute).next(),
            Shortcut::parse("mod-m")
        );
    }
}
