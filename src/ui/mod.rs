//! CPUI 0.4 desktop interface for blm-rs.
//!
//! Organized into focused submodules:
//! - [`actions`]: Centralized `cpui::actions!` commands and global `Keymap` shortcuts.
//! - [`theme`]: Theme presets, accent colors, embedded app icon, and tray menu builder.
//! - [`widgets`]: Shared zero-clone virtualized track/search lists, context menus, and Repeat-1
//!   widget.
//! - [`discover`]: Discover charts/feed, search/BV lookup, and video detail pages.
//! - [`now_playing`]: Now Playing and synchronized lyrics page.
//! - [`library`]: Favorites, local playlists, Bilibili favorites, history, and queue pages.
//! - [`settings`]: 10-band equalizer and settings pages.
//! - [`player`]: Persistent player bar, compact mini player, and floating desktop lyrics.
//! - [`downloads`]: Downloaded tracks manager (local playback, reveal-in-folder, delete).
//! - [`dialogs`]: Modal dialogs (close, playlist CRUD, favorite import, add-to-playlist,
//!   export-to-Bilibili, login, period picker, lyrics match, and delete download).

mod actions;
mod dialogs;
mod discover;
mod downloads;
mod library;
mod now_playing;
mod player;
mod settings;
pub mod theme;
mod widgets;

use cpui::{
    App, AppControl, Appearance, Bitmap, IconName, Options, TextScale, ToastPosition, Ui, Window, t,
};
use cpui_desktop::{SingleInstance, Tray, TrayEvent};
use std::sync::Arc;
use std::time::Instant;

use crate::i18n::AppLanguage;
use crate::models::{CloseAction, DiscoverSource, ThemePreset};
use crate::state::{AppState, NavTab};
use crate::storage::AppStorage;

/// Base height of the persistent player bar before DPI scaling.
pub(super) const PLAYER_BAR_BASE_HEIGHT: f32 = 84.0;
/// Unscaled vertical chrome above the now-playing page: 40px scroll padding + 1px separator.
pub(super) const NOW_PLAYING_VERTICAL_CHROME: f32 = 41.0;

pub(super) fn desktop_lyrics_window() -> Window {
    Window::named("desktop_lyrics")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LoginMethod {
    QrCode,
    Cookie,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ExportBiliMode {
    #[default]
    NewFolder,
    ExistingFolder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum NowPlayingTab {
    #[default]
    Lyrics,
    Queue,
}

const FULL_DIALOG_IDS: &[&str] = &[
    "close_confirm",
    "create_playlist",
    "rename_playlist",
    "delete_playlist",
    "remove_linked_track",
    "delete_download",
    "import_bili_fav",
    "export_bili_fav",
    "period_picker",
    "qr_login",
    "add_to_playlist",
    "lyric_match",
    "clear_history",
    "clear_queue",
    "logout_confirm",
    "unlink_bili_playlist",
];

pub(super) enum TrackListContext<'a> {
    General,
    Queue,
    Playlist(&'a str),
}

pub struct BlmApp {
    pub(super) state: AppState,
    applied_dark: bool,
    applied_preset: ThemePreset,
    applied_language: AppLanguage,
    pub(super) applied_lang_code: &'static str,
    pub(super) applied_overlay_language: AppLanguage,
    applied_text_scale: f32,
    pub(super) applied_overlay_text_scale: f32,
    applied_tray_state: (bool, bool, bool, bool, bool),
    pub(super) applied_lyrics_locked: bool,
    applied_toast_layout: Option<(bool, u32)>,
    ticked_in_update: bool,
    pub(super) window_hidden: bool,
    window_minimized: bool,
    pub(super) desktop_lyrics_open: bool,
    pub(super) desktop_lyrics_locked: bool,
    pub(super) pending_desktop_lyrics: Option<bool>,
    qr_bitmap_cache: Option<(String, Bitmap)>,
    resolved_font: Option<cpui::FontSpec>,
    pub(super) font_combo_options: Vec<(String, String)>,
    pub(super) font_combo_sig: Option<(usize, &'static str, String)>,
    pub(super) font_combo_selected: String,
    pub(super) lang_options_cache: Vec<(AppLanguage, String)>,
    pub(super) lang_options_pref: Option<AppLanguage>,
    pub(super) data_dir_cached: String,
    pub(super) disk_cache_mb_cached: (u64, String),
    pub(super) downloads_size_cache: (u64, String),
    pub(super) downloads_dir_cache: (Option<String>, String),
    pub(super) add_playlist_cache_sig: Option<u64>,
    pub(super) add_playlist_cache: Vec<(String, bool, String)>,
    pub(super) focus_search_pending: bool,
    pub(super) last_scrolled_lyric_key: Option<(u64, usize)>,
    pub(super) seek_preview: Option<(String, f64)>,
    pub(super) last_seek_sent: Instant,
    pub(super) progress_pressed: bool,
    pub(super) dialog_new_playlist: String,
    pub(super) dialog_add_playlist_err: String,
    pub(super) create_playlist_open: bool,
    pub(super) create_playlist_err: String,
    pub(super) rename_playlist_id: Option<String>,
    pub(super) rename_playlist_draft: String,
    pub(super) rename_playlist_err: String,
    pub(super) delete_playlist_target: Option<(String, String)>,
    /// `(playlist_id, track_unique_key, title)` for a pending linked-playlist removal.
    pub(super) remove_linked_track_target: Option<(String, String, String)>,
    pub(super) delete_download_target: Option<(String, String)>,
    pub(super) clear_history_confirm_open: bool,
    pub(super) clear_queue_confirm_open: bool,
    pub(super) logout_confirm_open: bool,
    pub(super) unlink_playlist_target: Option<(String, String)>,
    pub(super) import_fav_open: bool,
    pub(super) import_fav_err: String,
    pub(super) export_bili_playlist: Option<(String, String)>,
    pub(super) export_bili_resume: Option<(String, String)>,
    pub(super) export_bili_mode: ExportBiliMode,
    pub(super) export_bili_new_name: String,
    pub(super) export_bili_private: bool,
    pub(super) export_bili_target_fid: u64,
    pub(super) export_bili_target_fid_str: String,
    pub(super) export_bili_link_after: bool,
    pub(super) export_bili_err: String,
    pub(super) export_bili_folder_opts: Vec<(String, String)>,
    pub(super) export_bili_folder_sig: Option<u64>,
    pub(super) close_confirm_open: bool,
    pub(super) close_dont_ask: bool,
    pub(super) mini_expanded_for_close: bool,
    pub(super) period_picker_open: bool,
    pub(super) period_picker_year: Option<u16>,
    pub(super) period_picker_jump: String,
    pub(super) period_picker_err: String,
    pub(super) period_picker_cache_key: Option<(DiscoverSource, usize, u64, u64, &'static str)>,
    pub(super) period_picker_years: Vec<u16>,
    pub(super) period_picker_chips: Vec<(usize, u16, u64, String)>,
    pub(super) login_method: LoginMethod,
    /// Action currently waiting for the user to press a new shortcut in Settings.
    shortcut_capture: Option<actions::AppAction>,
    /// Last recorded shortcut rejected because another action still uses it.
    shortcut_conflict: Option<actions::ShortcutConflict>,
    pub(super) now_playing_tab: NowPlayingTab,
    pub(super) last_non_queue_tab: NavTab,
    pub(super) mini_mode: bool,
    pub(super) pending_close_full_dialogs: bool,
    pub(super) pending_resize: Option<(f32, f32)>,
    pub(super) always_on_top: bool,
    pub(super) pending_always_on_top: Option<bool>,
    pub(super) pending_hide_to_tray: bool,
    pub(super) pending_quit: bool,
    pub(super) force_quit: bool,
    waker_wired: bool,
    enable_tray: bool,
    tray_initialized: bool,
    app_icon: Option<Bitmap>,
    single_instance: Option<SingleInstance>,
    pub(super) tray: Option<Tray>,
    tray_events_buf: Vec<TrayEvent>,
}

impl BlmApp {
    pub fn with_storage(
        storage: AppStorage,
        single_instance: Option<SingleInstance>,
        app_icon: Option<Bitmap>,
        enable_tray: bool,
    ) -> anyhow::Result<Self> {
        let state = AppState::with_storage(storage)?;
        Ok(Self::from_state(
            state,
            single_instance,
            app_icon,
            enable_tray,
        ))
    }

    #[cfg(test)]
    pub fn new_for_test(app_icon: Option<Bitmap>) -> Self {
        let state = AppState::new_for_test();
        Self::from_state(state, None, app_icon, false)
    }

    fn from_state(
        state: AppState,
        single_instance: Option<SingleInstance>,
        app_icon: Option<Bitmap>,
        enable_tray: bool,
    ) -> Self {
        let dark = state.persisted.settings.dark_mode;
        let preset = state.persisted.settings.theme_preset;
        let language = state.persisted.settings.language.clone();
        let lang_code = language.resolve_code();
        let text_scale = state.persisted.settings.text_scale;
        let data_dir_cached = state.storage.data_dir().display().to_string();
        let downloads_dir_cache = (
            state.persisted.settings.download_dir.clone(),
            state.downloads_dir().display().to_string(),
        );
        let resolved_font = state
            .persisted
            .settings
            .font_family
            .as_deref()
            .and_then(theme::parse_font_spec)
            .filter(|spec| spec.check().is_ok());
        Self {
            state,
            applied_dark: dark,
            applied_preset: preset,
            applied_language: language.clone(),
            applied_lang_code: lang_code,
            applied_overlay_language: language,
            applied_text_scale: text_scale,
            applied_overlay_text_scale: 0.0,
            applied_tray_state: (false, false, false, false, false),
            applied_lyrics_locked: false,
            applied_toast_layout: None,
            ticked_in_update: false,
            window_hidden: false,
            window_minimized: false,
            desktop_lyrics_open: false,
            desktop_lyrics_locked: false,
            pending_desktop_lyrics: None,
            qr_bitmap_cache: None,
            resolved_font,
            font_combo_options: Vec::new(),
            font_combo_sig: None,
            font_combo_selected: String::new(),
            lang_options_cache: Vec::new(),
            lang_options_pref: None,
            data_dir_cached,
            disk_cache_mb_cached: (u64::MAX, String::new()),
            downloads_size_cache: (u64::MAX, String::new()),
            downloads_dir_cache,
            add_playlist_cache_sig: None,
            add_playlist_cache: Vec::new(),
            focus_search_pending: false,
            last_scrolled_lyric_key: None,
            seek_preview: None,
            last_seek_sent: Instant::now(),
            progress_pressed: false,
            dialog_new_playlist: String::new(),
            dialog_add_playlist_err: String::new(),
            create_playlist_open: false,
            create_playlist_err: String::new(),
            rename_playlist_id: None,
            rename_playlist_draft: String::new(),
            rename_playlist_err: String::new(),
            delete_playlist_target: None,
            remove_linked_track_target: None,
            delete_download_target: None,
            clear_history_confirm_open: false,
            clear_queue_confirm_open: false,
            logout_confirm_open: false,
            unlink_playlist_target: None,
            import_fav_open: false,
            import_fav_err: String::new(),
            export_bili_playlist: None,
            export_bili_resume: None,
            export_bili_mode: ExportBiliMode::default(),
            export_bili_new_name: String::new(),
            export_bili_private: false,
            export_bili_target_fid: 0,
            export_bili_target_fid_str: "0".to_string(),
            export_bili_link_after: true,
            export_bili_err: String::new(),
            export_bili_folder_opts: Vec::new(),
            export_bili_folder_sig: None,
            close_confirm_open: false,
            close_dont_ask: false,
            mini_expanded_for_close: false,
            period_picker_open: false,
            period_picker_year: None,
            period_picker_jump: String::new(),
            period_picker_err: String::new(),
            period_picker_cache_key: None,
            period_picker_years: Vec::new(),
            period_picker_chips: Vec::new(),
            login_method: LoginMethod::QrCode,
            shortcut_capture: None,
            shortcut_conflict: None,
            now_playing_tab: NowPlayingTab::Lyrics,
            last_non_queue_tab: NavTab::Discover,
            mini_mode: false,
            pending_close_full_dialogs: false,
            pending_resize: None,
            always_on_top: false,
            pending_always_on_top: None,
            pending_hide_to_tray: false,
            pending_quit: false,
            force_quit: false,
            waker_wired: false,
            enable_tray,
            tray_initialized: false,
            app_icon,
            single_instance,
            tray: None,
            tray_events_buf: Vec::new(),
        }
    }

    pub(super) fn open_add_to_playlist_dialog(
        &mut self,
        ui: &mut Ui<'_>,
        track: crate::models::Track,
    ) {
        self.state.add_to_playlist_target = Some(track);
        ui.open_dialog("add_to_playlist");
    }

    fn resolved_font(&self) -> Option<cpui::FontSpec> {
        self.resolved_font.clone()
    }

    pub fn window_options(&self) -> Options {
        let appearance = if self.state.persisted.settings.dark_mode {
            Appearance::Dark
        } else {
            Appearance::Light
        };
        let (light, dark) = theme::build_themes(self.state.persisted.settings.theme_preset);
        let mut opts = Options::new(t!("app-title").to_string())
            .app_id("io.blmrs.blm-rs")
            .locale(self.state.persisted.settings.language.to_cpui_locale())
            .keymap(actions::build_keymap(
                &self.state.persisted.settings.keymap_overrides,
            ))
            .text_scale(TextScale::Fixed(self.state.clamped_text_scale()))
            .size(1220, 780)
            .min_size(700, 560)
            .centered()
            .themes(light, dark)
            .appearance(appearance);
        if let Some(ref icon) = self.app_icon {
            opts = opts.icon(icon.clone());
        }
        if let Some(spec) = self.resolved_font() {
            opts = opts.font(spec);
        }
        opts
    }

    pub(super) fn desktop_lyrics_options(&self) -> Options {
        let (light, dark) = theme::build_themes(self.state.persisted.settings.theme_preset);
        let scale = self.state.clamped_text_scale();
        let ui_scale = scale.max(1.0);
        let win_w = (720.0 * ui_scale).round() as u32;
        let win_h = (122.0 * ui_scale).round() as u32;
        let mut opts = Options::new(t!("player-desktop-lyrics-window-title").to_string())
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .focused(false)
            .size(win_w, win_h)
            .text_scale(TextScale::Fixed(scale))
            .locale(self.state.persisted.settings.language.to_cpui_locale())
            .click_through(self.desktop_lyrics_locked)
            .themes(light, dark)
            .appearance(Appearance::Dark);
        if let Some(spec) = self.resolved_font() {
            opts = opts.font(spec);
        }
        opts
    }

    pub(super) fn reset_desktop_lyrics_state(&mut self) {
        self.desktop_lyrics_open = false;
        self.desktop_lyrics_locked = false;
        self.applied_lyrics_locked = false;
        self.applied_overlay_text_scale = 0.0;
    }

    pub(super) fn toggle_desktop_lyrics(&mut self) {
        if self.desktop_lyrics_open {
            self.reset_desktop_lyrics_state();
        } else {
            self.desktop_lyrics_open = true;
        }
        self.pending_desktop_lyrics = Some(self.desktop_lyrics_open);
        self.sync_tray_menu();
        self.state.trigger_wake();
    }

    fn sync_theme_and_locale(&mut self, ui: &mut Ui<'_>) {
        let want_dark = self.state.persisted.settings.dark_mode;
        let want_preset = self.state.persisted.settings.theme_preset;

        if want_preset != self.applied_preset {
            self.applied_preset = want_preset;
            let (light, dark) = theme::build_themes(want_preset);
            ui.set_themes(light, dark);
        }
        if want_dark != self.applied_dark {
            self.applied_dark = want_dark;
            ui.set_appearance(if want_dark {
                Appearance::Dark
            } else {
                Appearance::Light
            });
        }
        if self.applied_language != self.state.persisted.settings.language {
            self.applied_language = self.state.persisted.settings.language.clone();
            let code = self.applied_language.resolve_code();
            self.applied_lang_code = code;
            // Official CPUI i18n API: switches app Fluent text and framework Locale across
            // all windows.
            ui.set_language(code);
            ui.set_title(t!("app-title"));
            self.refresh_tray_menu_force();
        }
        let want_scale = self.state.clamped_text_scale();
        if (want_scale - self.applied_text_scale).abs() > 0.005 {
            self.applied_text_scale = want_scale;
            ui.set_text_scale(TextScale::Fixed(want_scale));
        }
    }

    pub(super) fn refresh_tray_menu_force(&mut self) {
        let state = (
            self.window_hidden || self.window_minimized,
            self.mini_mode,
            self.state.audio_snap.is_playing,
            self.desktop_lyrics_open,
            self.desktop_lyrics_locked,
        );
        self.applied_tray_state = state;
        if let Some(ref tray) = self.tray {
            tray.set_menu(&theme::build_tray_menu(
                state.0, state.1, state.2, state.3, state.4,
            ));
        }
    }

    pub(super) fn sync_tray_menu(&mut self) {
        let state = (
            self.window_hidden || self.window_minimized,
            self.mini_mode,
            self.state.audio_snap.is_playing,
            self.desktop_lyrics_open,
            self.desktop_lyrics_locked,
        );
        if state != self.applied_tray_state {
            self.refresh_tray_menu_force();
        }
    }

    pub(super) fn hide_to_tray(&mut self, ui: &mut Ui<'_>) {
        self.window_hidden = true;
        self.sync_tray_menu();
        ui.hide_window();
    }

    pub(super) fn prepare_quit(&mut self) {
        self.force_quit = true;
        self.pending_quit = true;
        // Drop Tray & SingleInstance immediately so the Windows notification icon vanishes at once
        self.tray = None;
        self.single_instance = None;
        self.state.save_persisted_sync();
        self.state.audio.shutdown();
        self.state.trigger_wake();
    }

    pub(super) fn mini_window_size(&self) -> (f32, f32) {
        let scale = self.state.ui_scale();
        ((420.0 * scale).round(), (190.0 * scale).round())
    }

    pub(super) fn any_modal_open(&self) -> bool {
        self.close_confirm_open
            || self.create_playlist_open
            || self.rename_playlist_id.is_some()
            || self.delete_playlist_target.is_some()
            || self.remove_linked_track_target.is_some()
            || self.delete_download_target.is_some()
            || self.clear_history_confirm_open
            || self.clear_queue_confirm_open
            || self.logout_confirm_open
            || self.unlink_playlist_target.is_some()
            || self.import_fav_open
            || self.export_bili_playlist.is_some()
            || self.period_picker_open
            || self.state.qr_modal_open
            || self.state.add_to_playlist_target.is_some()
            || self.state.lyric_manual_open
    }

    pub(super) fn toggle_mini_mode(&mut self) {
        self.mini_mode = !self.mini_mode;
        self.mini_expanded_for_close = false;
        if self.mini_mode {
            self.dismiss_all_modals();
            self.pending_resize = Some(self.mini_window_size());
        } else {
            // Restore the launch content size (logical pixels); window size is not scaled by the
            // text-scale setting, so scaling here would grow the window on every mini round-trip.
            self.pending_resize = Some((1220.0, 780.0));
            if self.always_on_top {
                self.always_on_top = false;
                self.pending_always_on_top = Some(false);
            }
        }
        self.sync_tray_menu();
    }

    /// Dismisses transient full-window dialogs and schedules closing their CPUI dialog ids so
    /// transitions like entering mini mode or prompting to quit never stack two modals.
    fn dismiss_all_modals(&mut self) {
        self.close_confirm_open = false;
        self.create_playlist_open = false;
        self.create_playlist_err.clear();
        self.rename_playlist_id = None;
        self.rename_playlist_draft.clear();
        self.rename_playlist_err.clear();
        self.delete_playlist_target = None;
        self.remove_linked_track_target = None;
        self.delete_download_target = None;
        self.clear_history_confirm_open = false;
        self.clear_queue_confirm_open = false;
        self.logout_confirm_open = false;
        self.unlink_playlist_target = None;
        self.import_fav_open = false;
        self.import_fav_err.clear();
        self.export_bili_playlist = None;
        self.export_bili_resume = None;
        self.export_bili_err.clear();
        self.export_bili_new_name.clear();
        self.export_bili_target_fid = 0;
        self.export_bili_target_fid_str = "0".to_string();
        self.export_bili_private = false;
        self.export_bili_link_after = true;
        self.period_picker_open = false;
        self.period_picker_year = None;
        self.period_picker_jump.clear();
        self.period_picker_err.clear();
        self.state.close_login_modal();
        self.login_method = LoginMethod::QrCode;
        self.state.add_to_playlist_target = None;
        self.dialog_new_playlist.clear();
        self.dialog_add_playlist_err.clear();
        self.state.lyric_manual_open = false;
        self.pending_close_full_dialogs = true;
    }

    fn poll_file_dialogs(&mut self, ui: &mut Ui<'_>) {
        if let Some(first) = widgets::picked_file_path(ui, "export_playlists") {
            self.state.export_playlists_to(&first);
        }
        if let Some(first) = widgets::picked_file_path(ui, "import_playlists") {
            self.state.import_playlists_from(&first);
        }
        if let Some(first) = widgets::picked_file_path(ui, "pick_download_dir") {
            self.state.persisted.settings.download_dir = Some(first.display().to_string());
            self.state.save_persisted();
        }
        if let Some(first) = widgets::picked_file_path(ui, "pick_font_file") {
            let p = first.display().to_string();
            if let Some(spec) = crate::ui::theme::parse_font_spec(&p)
                && spec.check().is_ok()
            {
                self.resolved_font = Some(spec);
                self.state.persisted.settings.font_family = Some(p);
                self.state.save_persisted();
                self.state
                    .set_toast(t!("settings-font-saved-toast").to_string());
            } else {
                self.state
                    .set_toast(t!("settings-font-invalid-toast").to_string());
            }
        }
    }

    pub(super) fn qr_bitmap(&mut self) -> Option<Bitmap> {
        let session = self.state.qr_session.as_ref()?;
        if let Some((ref key, ref bmp)) = self.qr_bitmap_cache
            && key == &session.qrcode_key
        {
            return Some(bmp.clone());
        }
        if let Ok(bmp) = Bitmap::from_png(&session.png_bytes) {
            self.qr_bitmap_cache = Some((session.qrcode_key.clone(), bmp.clone()));
            return Some(bmp);
        }
        None
    }

    fn render_sidebar(&mut self, ui: &mut Ui<'_>) {
        let accent = ui.theme().accent;
        let mut do_logout = false;
        let mut do_login = false;

        ui.column()
            .w(226)
            .h_fill()
            .bg_surface()
            .p(12)
            .gap(6)
            .children(|ui| {
                ui.row().items_center().gap(10).px(6).py(6).children(|ui| {
                    if let Some(ref icon) = self.app_icon {
                        ui.image(icon).size(34, 34);
                    } else {
                        ui.column()
                            .size(34, 34)
                            .rounded_lg()
                            .bg_muted()
                            .center()
                            .children(|ui| {
                                ui.icon(IconName::Music).size(18).text_color(accent);
                            });
                    }
                    ui.column().gap(1).children(|ui| {
                        ui.text("blm-rs").font_bold().text_size(16);
                        ui.text(t!("app-subtitle")).text_sm().muted();
                    });
                });

                ui.separator();

                ui.sidebar_label(t!("nav-section-online"));
                ui.sidebar_item(
                    &mut self.state.active_tab,
                    NavTab::Discover,
                    t!("nav-discover"),
                )
                .icon(IconName::Compass);
                ui.sidebar_item(&mut self.state.active_tab, NavTab::Search, t!("nav-search"))
                    .icon(IconName::Search);
                ui.sidebar_item(
                    &mut self.state.active_tab,
                    NavTab::NowPlaying,
                    t!("nav-now-playing"),
                )
                .icon(IconName::Headphones);

                if let Some(ref detail) = self.state.selected_video {
                    ui.sidebar_item(
                        &mut self.state.active_tab,
                        NavTab::VideoDetail,
                        t!("nav-video-detail"),
                    )
                    .icon(IconName::ListOrdered)
                    .badge(t!("video-pages-short", count = detail.pages.len() as i64));
                } else if self.state.video_loading || self.state.video_error.is_some() {
                    // Keep the entry reachable while loading or after a failure so the user can
                    // return to the retry page instead of losing the sidebar item.
                    ui.sidebar_item(
                        &mut self.state.active_tab,
                        NavTab::VideoDetail,
                        t!("nav-video-detail"),
                    )
                    .icon(IconName::ListOrdered);
                }

                ui.sidebar_label(t!("nav-section-library"));
                let pl_count = self.state.persisted.playlists.len();
                let bili_fav_count = self.state.bili_fav_folders.len();
                let q_len = self.state.queue.len();
                let dl_len = self.state.persisted.downloads.len();
                let history_len = self.state.persisted.history.len();
                let eq_on = self.state.persisted.settings.eq.enabled;

                for (tab, label, icon, count) in [
                    (
                        NavTab::Playlists,
                        t!("nav-playlists"),
                        IconName::Folder,
                        pl_count,
                    ),
                    (
                        NavTab::BiliFavs,
                        t!("nav-bili-favs"),
                        IconName::Star,
                        bili_fav_count,
                    ),
                    (
                        NavTab::History,
                        t!("nav-history"),
                        IconName::History,
                        history_len,
                    ),
                    (NavTab::Queue, t!("nav-queue"), IconName::List, q_len),
                    (
                        NavTab::Downloads,
                        t!("nav-downloads"),
                        IconName::Download,
                        dl_len,
                    ),
                ] {
                    ui.sidebar_item(&mut self.state.active_tab, tab, label)
                        .icon(icon)
                        .when(count > 0, |it| it.badge(count));
                }

                ui.sidebar_item(
                    &mut self.state.active_tab,
                    NavTab::Equalizer,
                    t!("nav-equalizer"),
                )
                .icon(IconName::Layers)
                .when(eq_on, |it| it.badge(t!("eq-badge-on")));

                ui.spacer();
                ui.separator();

                // Account card (borrows `&self.state.user` — zero clone)
                if let Some(ref user) = self.state.user {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .gap(8)
                        .px(6)
                        .py(4)
                        .children(|ui| {
                            ui.icon(IconName::UserCheck).size(16).text_color(accent);
                            ui.column().w_fill().min_w(0).gap(1).children(|ui| {
                                ui.text(&user.uname)
                                    .font_medium()
                                    .text_sm()
                                    .truncate()
                                    .w_fill();
                                let tag = if user.is_vip {
                                    t!("account-vip")
                                } else {
                                    t!("account-signed-in")
                                };
                                ui.text(tag).text_size(11).muted();
                            });
                            if ui
                                .button(t!("account-logout"))
                                .ghost()
                                .small()
                                .icon(IconName::LogOut)
                                .icon_only()
                                .tooltip(t!("account-logout"))
                                .clicked()
                            {
                                do_logout = true;
                            }
                        });
                } else if ui
                    .button(t!("account-login"))
                    .outline()
                    .w_fill()
                    .icon(IconName::LogIn)
                    .clicked()
                {
                    do_login = true;
                }

                // Theme toggle & settings row
                ui.row().w_fill().gap(6).children(|ui| {
                    let dark = self.state.persisted.settings.dark_mode;
                    let theme_icon = if dark { IconName::Sun } else { IconName::Moon };
                    let theme_label = if dark {
                        t!("theme-light-short")
                    } else {
                        t!("theme-dark-short")
                    };
                    if ui
                        .button(theme_label)
                        .ghost()
                        .small()
                        .icon(theme_icon)
                        .w_fill()
                        .clicked()
                    {
                        self.state.persisted.settings.dark_mode = !dark;
                        self.state.save_persisted();
                    }
                    ui.button(t!("nav-settings"))
                        .ghost()
                        .small()
                        .icon(IconName::Settings)
                        .w_fill()
                        .action(actions::AppAction::OpenSettings);
                });
            });

        if do_logout {
            self.logout_confirm_open = true;
            ui.open_dialog("logout_confirm");
        }
        if do_login {
            self.state.start_qr_login();
        }
    }

    fn render_main_content(&mut self, ui: &mut Ui<'_>) {
        let tab = self.state.active_tab;
        match tab {
            // Virtualized list pages manage their own inner `ui.list` scrolling with pinned headers
            NavTab::Discover
            | NavTab::Search
            | NavTab::VideoDetail
            | NavTab::Playlists
            | NavTab::BiliFavs
            | NavTab::History
            | NavTab::Queue
            | NavTab::Downloads => {
                ui.column().fill().p(20).children(|ui| match tab {
                    NavTab::Discover => self.render_discover_page(ui),
                    NavTab::Search => self.render_search_page(ui),
                    NavTab::VideoDetail => self.render_video_detail_page(ui),
                    NavTab::Playlists => self.render_playlists_page(ui),
                    NavTab::BiliFavs => self.render_bili_favs_page(ui),
                    NavTab::History => self.render_history_page(ui),
                    NavTab::Queue => self.render_queue_page(ui),
                    NavTab::Downloads => self.render_downloads_page(ui),
                    _ => {}
                });
            }
            // Form and split-pane pages scroll as a unified viewport
            NavTab::NowPlaying | NavTab::Equalizer | NavTab::Settings => {
                ui.scroll().fill().p(20).children(|ui| match tab {
                    NavTab::NowPlaying => self.render_now_playing_page(ui),
                    NavTab::Equalizer => self.render_equalizer_page(ui),
                    NavTab::Settings => self.render_settings_page(ui),
                    _ => {}
                });
            }
        }
    }
}

impl App for BlmApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        if self.pending_quit {
            self.tray = None;
            self.single_instance = None;
            if self.desktop_lyrics_open {
                self.desktop_lyrics_open = false;
                app.close_window(desktop_lyrics_window());
            }
            app.quit();
            return;
        }

        // Create Tray inside App::update once the platform event loop is running
        // (per CPUI desktop integration guide; required for macOS NSStatusItem).
        if self.enable_tray && !self.tray_initialized {
            self.tray_initialized = true;
            if let Some(ref icon) = self.app_icon
                && let Ok(tray) = Tray::new("io.blmrs.blm-rs", icon)
            {
                tray.wake_with(app.waker());
                tray.set_tooltip("blm-rs");
                self.tray = Some(tray);
                self.refresh_tray_menu_force();
            }
        }

        if let Some(want_open) = self.pending_desktop_lyrics.take() {
            let win = desktop_lyrics_window();
            if want_open {
                self.applied_lyrics_locked = self.desktop_lyrics_locked;
                app.open_window(win, self.desktop_lyrics_options());
            } else {
                self.applied_lyrics_locked = false;
                app.close_window(win);
            }
        }

        if !self.waker_wired {
            self.waker_wired = true;
            let waker = app.waker();
            if let Some(ref single) = self.single_instance {
                single.wake_with(waker.clone());
            }
            if let Some(ref tray) = self.tray {
                tray.wake_with(waker.clone());
            }
            self.state.set_wake_callback(Arc::new(move || waker.wake()));
        }

        // Advance background playback/async events even while window is hidden in the system tray
        self.state.tick();
        self.ticked_in_update = true;
        let primary_win = Window::MAIN;
        self.window_minimized = app.is_window_minimized(primary_win);
        self.sync_tray_menu();

        let show_main = |this: &mut Self, app: &mut AppControl<'_>| {
            this.window_hidden = false;
            this.window_minimized = false;
            app.show_window(primary_win);
            app.focus_window(primary_win);
            this.sync_tray_menu();
        };
        let toggle_main_vis = |this: &mut Self, app: &mut AppControl<'_>| {
            if app.is_window_visible(primary_win) && !app.is_window_minimized(primary_win) {
                this.window_hidden = true;
                this.window_minimized = false;
                app.hide_window(primary_win);
                this.sync_tray_menu();
            } else {
                show_main(this, app);
            }
        };

        // macOS Dock icon click when main window is hidden
        if app.reopened() {
            show_main(self, app);
        }

        if self.pending_hide_to_tray {
            self.pending_hide_to_tray = false;
            self.window_hidden = true;
            app.hide_window(primary_win);
            self.sync_tray_menu();
        }

        if let Some(ref single) = self.single_instance
            && single.activations().count() > 0
        {
            show_main(self, app);
        }

        self.tray_events_buf.clear();
        if let Some(ref tray) = self.tray {
            self.tray_events_buf.extend(tray.events());
        }
        for i in 0..self.tray_events_buf.len() {
            match self.tray_events_buf[i].clone() {
                TrayEvent::Clicked => toggle_main_vis(self, app),
                TrayEvent::Menu(id) => match id.as_str() {
                    "toggle_vis" => toggle_main_vis(self, app),
                    "mini" => {
                        self.toggle_mini_mode();
                        show_main(self, app);
                    }
                    "desktop_lyrics" => {
                        if self.desktop_lyrics_open {
                            self.reset_desktop_lyrics_state();
                            app.close_window(desktop_lyrics_window());
                        } else {
                            self.desktop_lyrics_open = true;
                            self.applied_lyrics_locked = self.desktop_lyrics_locked;
                            app.open_window(desktop_lyrics_window(), self.desktop_lyrics_options());
                        }
                        self.sync_tray_menu();
                    }
                    "lock_lyrics" => {
                        self.desktop_lyrics_locked = !self.desktop_lyrics_locked;
                        self.sync_tray_menu();
                        self.state.trigger_wake();
                    }
                    "toggle" => {
                        self.state.toggle_play_pause();
                        self.sync_tray_menu();
                    }
                    "prev" => self.state.prev_track(),
                    "next" => self.state.next_track(),
                    "quit" => {
                        self.prepare_quit();
                        if self.desktop_lyrics_open {
                            self.desktop_lyrics_open = false;
                            app.close_window(desktop_lyrics_window());
                        }
                        app.quit();
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    fn close_requested(&mut self, window: Window) -> bool {
        if window == desktop_lyrics_window() {
            self.reset_desktop_lyrics_state();
            self.sync_tray_menu();
            return true;
        }
        if self.force_quit {
            self.tray = None;
            self.single_instance = None;
            return true;
        }
        if self.tray.is_none() {
            self.prepare_quit();
            return false;
        }
        match self.state.persisted.settings.close_action {
            CloseAction::Quit => {
                self.prepare_quit();
                false
            }
            CloseAction::MinimizeToTray => {
                self.pending_hide_to_tray = true;
                false
            }
            CloseAction::Ask => {
                // Never stack the quit confirmation on top of another modal: close existing
                // dialogs first, then ask.
                self.dismiss_all_modals();
                self.close_confirm_open = true;
                self.close_dont_ask = false;
                if self.mini_mode && !self.mini_expanded_for_close {
                    self.mini_expanded_for_close = true;
                    let scale = self.state.ui_scale();
                    let (mw, mh) = self.mini_window_size();
                    self.pending_resize = Some((
                        (460.0 * scale).round().max(mw),
                        (270.0 * scale).round().max(mh),
                    ));
                }
                false
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        if self.pending_quit {
            self.tray = None;
            self.single_instance = None;
            ui.quit();
            return;
        }

        if ui.window() == desktop_lyrics_window() {
            self.render_desktop_lyrics_window(ui);
            return;
        }

        if self.pending_hide_to_tray {
            self.pending_hide_to_tray = false;
            self.hide_to_tray(ui);
        }

        self.sync_theme_and_locale(ui);
        self.poll_file_dialogs(ui);
        let capturing_shortcut = self.handle_shortcut_capture(ui);
        if !capturing_shortcut {
            self.handle_actions(ui);
        }
        if self.state.active_tab != NavTab::Queue {
            self.last_non_queue_tab = self.state.active_tab;
        }

        if std::mem::take(&mut self.pending_close_full_dialogs) {
            for &id in FULL_DIALOG_IDS {
                if ui.is_dialog_open(id) {
                    ui.close_dialog(id);
                }
            }
        }

        if let Some((w, h)) = self.pending_resize.take() {
            ui.set_window_size(w, h);
        }
        if let Some(on_top) = self.pending_always_on_top.take() {
            ui.set_always_on_top(on_top);
        }

        if !std::mem::take(&mut self.ticked_in_update) {
            self.state.tick();
            self.sync_tray_menu();
        }
        if let Some(delay) = self.state.next_repaint_interval() {
            ui.request_repaint_after(delay);
        }
        if let Some((pl_id, pl_name)) = self.export_bili_resume.take() {
            if self.state.qr_modal_open {
                // Login still in progress: keep waiting for the user to finish.
                self.export_bili_resume = Some((pl_id, pl_name));
            } else if self.state.user.is_some() {
                self.export_bili_err.clear();
                self.export_bili_playlist = Some((pl_id, pl_name));
            } else if self.state.nav_check_pending {
                // QR success closes the modal and saves cookies before the async nav check fills
                // in `state.user`; keep the request pending across that one-frame gap instead of
                // discarding it.
                self.export_bili_resume = Some((pl_id, pl_name));
            }
            // Otherwise the login dialog was dismissed without signing in; drop the request.
        }

        let bar_h = (PLAYER_BAR_BASE_HEIGHT * self.state.ui_scale()).round();
        let toast_sig = (self.mini_mode, bar_h as u32);
        if self.applied_toast_layout != Some(toast_sig) {
            self.applied_toast_layout = Some(toast_sig);
            ui.set_toast_position(ToastPosition::BottomRight);
            ui.set_toast_insets(cpui::Edges {
                top: 16.0,
                right: 16.0,
                bottom: if self.mini_mode { 12.0 } else { bar_h + 12.0 },
                left: 16.0,
            });
        }
        for msg in self.state.drain_toasts() {
            ui.toast(msg);
        }

        if self.mini_mode {
            self.render_mini_player(ui);
            self.render_close_confirm_dialog(ui);
        } else {
            ui.column().fill().children(|ui| {
                ui.row().fill().children(|ui| {
                    self.render_sidebar(ui);
                    ui.vertical_separator();
                    self.render_main_content(ui);
                });

                self.render_player_bar(ui);
            });

            self.render_dialogs(ui);
        }
    }
}

#[cfg(test)]
mod ui_render_tests {
    use super::*;
    use crate::lyrics::{LyricCandidate, LyricLine, LyricSource, LyricStatus, LyricsDoc};
    use crate::models::{SearchItem, ThemePreset, Track};
    use cpui::{Key, Shortcut};
    use cpui_test::{Harness, Role, Setup};
    use std::path::Path;

    fn lock_ui_lang_test() -> std::sync::MutexGuard<'static, ()> {
        crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn dump_snapshot(snap: &cpui::Snapshot, name: &str) {
        let Ok(dir) = std::env::var("BLM_DUMP_UI_DIR") else {
            return;
        };
        let _ = std::fs::create_dir_all(&dir);
        let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
        for &px in &snap.pixels {
            let a = ((px >> 24) & 0xFF) as u8;
            let r = ((px >> 16) & 0xFF) as u8;
            let g = ((px >> 8) & 0xFF) as u8;
            let b = (px & 0xFF) as u8;
            rgba.extend_from_slice(&[r, g, b, if a == 0 { 255 } else { a }]);
        }
        if let Some(img) = image::RgbaImage::from_raw(snap.width, snap.height, rgba) {
            let _ = img.save(Path::new(&dir).join(name));
        }
    }

    fn count_bright_pixels(
        snap: &cpui::Snapshot,
        x0: u32,
        y0: u32,
        x1: u32,
        y1: u32,
        luma_min: u32,
    ) -> usize {
        let mut count = 0usize;
        let x1 = x1.min(snap.width);
        let y1 = y1.min(snap.height);
        for y in y0..y1 {
            let row = (y * snap.width) as usize;
            for x in x0..x1 {
                let px = snap.pixels[row + x as usize];
                let r = (px >> 16) & 0xFF;
                let g = (px >> 8) & 0xFF;
                let b = px & 0xFF;
                let luma = (r * 3 + g * 6 + b) / 10;
                if luma >= luma_min {
                    count += 1;
                }
            }
        }
        count
    }

    fn sample_app_with_lyrics() -> BlmApp {
        let icon = theme::load_app_icon();
        let mut app = BlmApp::new_for_test(icon);
        app.state.persisted.settings.dark_mode = true;
        app.state.persisted.settings.theme_preset = ThemePreset::Classic;
        app.state.persisted.settings.language = AppLanguage::ZhCn;
        std::sync::Arc::make_mut(&mut app.state.persisted.playlists).clear();
        std::sync::Arc::make_mut(&mut app.state.persisted.favorites).clear();
        std::sync::Arc::make_mut(&mut app.state.persisted.history).clear();
        cpui::i18n::set_language("zh-CN");
        let track = Track {
            bvid: "BV1habs6bEPK".to_string(),
            aid: 1,
            cid: 12345,
            page: 1,
            title: "海阔天空".to_string(),
            raw_title: "海阔天空".to_string(),
            artist: "Beyond".to_string(),
            artist_mid: 1,
            cover_url: String::new(),
            duration_secs: 257,
            part_title: None,
        };
        app.state.music_center_hot = (0..12)
            .map(|i| SearchItem {
                bvid: format!("BV1test{i:06}"),
                aid: i + 1,
                cid: 0,
                title: format!("B站热歌榜测试曲目 #{:02}", i + 1),
                raw_title: format!("B站热歌榜测试曲目 #{:02}", i + 1),
                artist: "Test Artist".to_string(),
                artist_mid: i + 1,
                cover_url: String::new(),
                duration_secs: 215 + i * 7,
                play_count: 125_000 * (i + 1),
            })
            .collect();
        app.state.discover_loading = false;
        app.state.queue = vec![track.clone()];
        app.state.current_index = Some(0);
        app.state.current_track = Some(track);
        app.state.current_quality_label = "HQ AAC 183 kbps".to_string();
        app.state.audio_snap.position_secs = 22.0;
        app.state.audio_snap.duration_secs = 257.0;
        app.state.audio_snap.is_loaded = true;
        app.state.lyric_status = LyricStatus::Loaded(std::sync::Arc::new(LyricsDoc {
            source: LyricSource::LrcLib,
            matched_title: "海阔天空".to_string(),
            matched_artist: "BEYOND".to_string(),
            synced: true,
            lines: vec![
                LyricLine {
                    time_secs: 5.0,
                    text: "今天我 寒夜里看雪飘过".to_string(),
                    translation: None,
                },
                LyricLine {
                    time_secs: 15.0,
                    text: "怀着冷却了的心窝漂远方".to_string(),
                    translation: None,
                },
                LyricLine {
                    time_secs: 21.0,
                    text: "风雨里追赶 雾里分不清影踪".to_string(),
                    translation: Some("Chasing through the wind and rain".to_string()),
                },
                LyricLine {
                    time_secs: 30.0,
                    text: "天空海阔你与我 可会变（谁没在变）".to_string(),
                    translation: None,
                },
                LyricLine {
                    time_secs: 40.0,
                    text: "多少次 迎着冷眼与嘲笑".to_string(),
                    translation: None,
                },
                LyricLine {
                    time_secs: 48.0,
                    text: "从没有放弃过心中的理想".to_string(),
                    translation: None,
                },
            ],
        }));
        app.state.lyric_candidates = vec![LyricCandidate {
            source: LyricSource::LrcLib,
            id: "1".to_string(),
            title: "海阔天空 (1993 经典原版重制高清无损超长副标题测试溢出)".to_string(),
            artist: "BEYOND".to_string(),
            album: "乐与怒 (Rock and Roll 30th Anniversary)".to_string(),
            duration_secs: 257,
            has_synced: true,
            synced_lrc: None,
            plain_lyrics: None,
        }];
        app.state.active_tab = NavTab::Discover;
        app
    }

    fn new_harness(app: BlmApp) -> Harness<BlmApp> {
        let (_, dark) = theme::build_themes(ThemePreset::Classic);
        let mut h = Harness::with(Setup::new().size(1220.0, 780.0).theme(dark), app);
        h.ctx.set_keymap(actions::build_keymap(""));
        h.frame();
        h
    }

    /// Official `cpui-test` end-to-end interactive test: navigation, shortcuts, focus,
    /// live Fluent i18n switching, playlist CRUD and danger `alert_dialog`, EQ, and slider
    /// accessibility.
    #[test]
    fn test_cpui_harness_end_to_end_interactions() {
        let _guard = lock_ui_lang_test();
        let mut h = new_harness(sample_app_with_lyrics());

        // 1. Verify accessible sliders exist on the Player Bar
        assert!(h.find(Role::Slider, "播放进度").is_some());
        assert!(h.find(Role::Slider, "音量").is_some());

        // 2. Global shortcut Ctrl+F switches to Search and focuses the Search input
        h.shortcut(Shortcut::command('f'));
        assert_eq!(h.app.state.active_tab, NavTab::Search);
        h.type_text("YOASOBI");
        assert_eq!(h.app.state.search_input, "YOASOBI");

        // 3. Global shortcut Ctrl+M toggles Mute; Ctrl+L toggles Desktop Lyrics;
        // Ctrl+Shift+M toggles Mini Mode.
        let was_muted = h.app.state.muted;
        h.shortcut(Shortcut::command('m'));
        assert_eq!(h.app.state.muted, !was_muted);
        h.shortcut(Shortcut::command('l'));
        assert!(h.app.desktop_lyrics_open);
        h.shortcut(Shortcut::command('l'));
        assert!(!h.app.desktop_lyrics_open);
        h.shortcut(Shortcut::command('m').shift());
        assert!(h.app.mini_mode);
        h.shortcut(Shortcut::command('m').shift());
        assert!(!h.app.mini_mode);

        // 4. Playlists CRUD + native `alert_dialog` delete protection
        h.app.state.active_tab = NavTab::Playlists;
        h.frame();
        h.click(Role::Button, "新建歌单");
        // Empty submission should trigger field error and stay open
        h.click(Role::Button, "确定");
        assert!(h.app.create_playlist_open);
        assert!(!h.app.create_playlist_err.is_empty());
        // Type valid name and confirm via Enter
        h.type_text("Focus Mix");
        h.key(Key::Enter);
        assert!(!h.app.create_playlist_open);
        assert_eq!(h.app.state.persisted.playlists.len(), 1);
        assert_eq!(h.app.state.persisted.playlists[0].name, "Focus Mix");

        // Rename playlist
        h.click(Role::Button, "重命名");
        h.shortcut(Shortcut::command('a'));
        h.type_text("Night Coding");
        h.click(Role::Button, "确定");
        assert_eq!(h.app.state.persisted.playlists[0].name, "Night Coding");

        // Export-to-Bilibili dialog open/cancel + linked Bilibili sync controls
        h.click(Role::Button, "导出到 B 站收藏夹");
        assert!(h.app.export_bili_playlist.is_some());
        h.click(Role::Button, "取消");
        assert!(h.app.export_bili_playlist.is_none());
        std::sync::Arc::make_mut(&mut h.app.state.persisted.playlists)[0].linked_fav_id =
            Some(998877);
        h.frame();
        assert!(h.find(Role::Button, "从 B 站更新").is_some());
        h.click(Role::Button, "取消关联");
        assert!(h.app.unlink_playlist_target.is_some());
        h.frame();
        h.click(Role::Button, "取消关联");
        assert!(h.app.state.persisted.playlists[0].linked_fav_id.is_none());

        // Delete playlist -> opens native `alert_dialog`, then confirm deletion
        h.click(Role::Button, "删除歌单");
        assert!(h.app.delete_playlist_target.is_some());
        h.click(Role::Button, "删除歌单");
        assert!(h.app.state.persisted.playlists.is_empty());

        // 5. Equalizer: enable preset & reset
        h.app.state.active_tab = NavTab::Equalizer;
        h.frame();
        h.click(Role::Button, "低音增强");
        assert!(h.app.state.persisted.settings.eq.enabled);
        assert!(h.app.state.persisted.settings.eq.gains_db[0] > 0.0);
        h.click(Role::Button, "重置归零");
        assert!(
            h.app
                .state
                .persisted
                .settings
                .eq
                .gains_db
                .iter()
                .all(|&g| g.abs() < 0.001)
        );

        // 6. Settings + Live Fluent i18n switching (zh-CN -> en-US -> zh-CN)
        h.shortcut(Shortcut::command(','));
        assert_eq!(h.app.state.active_tab, NavTab::Settings);
        h.click(Role::Button, "English");
        h.frame();
        assert!(h.find(Role::Heading, "Settings").is_some());
        assert!(h.find(Role::Slider, "Playback Progress").is_some());
        h.click(Role::Button, "简体中文");
        h.frame();
        assert!(h.find(Role::Heading, "设置").is_some());

        // 7. Now Playing: Full lyrics toggle + Manual Match dialog + Queue sub-tab switching
        h.app.state.active_tab = NavTab::NowPlaying;
        h.frame();
        h.click(Role::Button, "全文");
        assert!(h.app.state.lyric_full_view);
        h.click(Role::Button, "跟随");
        assert!(!h.app.state.lyric_full_view);
        h.click(Role::Button, "手动匹配");
        assert!(h.app.state.lyric_manual_open);
        h.click(Role::Button, "取消");
        assert!(!h.app.state.lyric_manual_open);
        // Queue sub-tab inside Now Playing must persist across frames and render queue tracks
        let find_np_tab = |harness: &Harness<BlmApp>, prefix: &str| {
            harness
                .all(Role::RadioButton)
                .into_iter()
                .chain(harness.all(Role::Button))
                .find(|el| {
                    let (cx, cy) = el.center();
                    cx > 240.0 && cy < 250.0 && el.name().is_some_and(|n| n.starts_with(prefix))
                })
                .expect("Now Playing segmented tab should exist")
                .center()
        };
        let queue_btn = find_np_tab(&h, "播放队列");
        h.click_at(queue_btn);
        assert_eq!(h.app.now_playing_tab, NowPlayingTab::Queue);
        // Verify queue sub-tab stays active across subsequent frames
        h.frame();
        assert_eq!(h.app.now_playing_tab, NowPlayingTab::Queue);
        let lyrics_btn = find_np_tab(&h, "歌词");
        h.click_at(lyrics_btn);
        assert_eq!(h.app.now_playing_tab, NowPlayingTab::Lyrics);

        // 8. Verify browsing another UID's folders does not mark them as syncable own folders,
        //    and toggling Mini Mode clears transient dialogs & stale close-expand flags
        h.app.state.set_test_user(crate::models::BiliUser {
            mid: 1,
            uname: "tester".to_string(),
            face: String::new(),
            is_vip: false,
        });
        h.app.state.bili_own_fav_folders = vec![crate::models::FavFolder {
            id: 100,
            title: "My Folder".to_string(),
            media_count: 5,
            cover_url: None,
        }];
        h.app.state.bili_fav_folders = vec![crate::models::FavFolder {
            id: 200,
            title: "Other Folder".to_string(),
            media_count: 3,
            cover_url: None,
        }];
        h.app.state.selected_fav_folder_id = Some(200);
        h.app.state.active_tab = NavTab::BiliFavs;
        h.frame();
        assert!(h.find(Role::Button, "同步为本地歌单").is_none());
        assert!(h.find(Role::Button, "完整导入为本地歌单").is_some());

        // Ctrl+F behind an open modal must not hijack `active_tab`; Escape dismisses the modal
        // cleanly.
        h.app.create_playlist_open = true;
        h.frame();
        let prev_tab = h.app.state.active_tab;
        h.shortcut(Shortcut::command('f'));
        assert_eq!(h.app.state.active_tab, prev_tab);
        h.key(Key::Escape);
        assert!(!h.app.create_playlist_open);

        // Toggling Mini Mode (e.g. via tray) clears transient flags and CPUI dialogs
        h.app.create_playlist_open = true;
        h.app.mini_expanded_for_close = true;
        h.app.toggle_mini_mode();
        h.frame();
        assert!(h.app.mini_mode);
        assert!(!h.app.create_playlist_open);
        assert!(!h.app.mini_expanded_for_close);
        h.shortcut(Shortcut::command('m').shift());
        assert!(!h.app.mini_mode);

        // Switching to mini mode while `add_to_playlist` is open must leave zero ghost dialog
        // on restore.
        h.app.state.add_to_playlist_target = h.app.state.current_track.clone();
        h.frame();
        assert!(h.find(Role::Button, "新建并加入").is_some());
        h.app.toggle_mini_mode();
        h.frame();
        assert!(h.app.mini_mode);
        assert!(h.app.state.add_to_playlist_target.is_none());
        h.app.toggle_mini_mode();
        h.frame();
        assert!(!h.app.mini_mode);
        assert!(h.find(Role::Button, "新建并加入").is_none());

        // 9. Visit remaining tabs to guarantee zero panics/accessibility issues across all views
        for tab in [
            NavTab::Discover,
            NavTab::BiliFavs,
            NavTab::History,
            NavTab::Queue,
            NavTab::Downloads,
        ] {
            h.app.state.active_tab = tab;
            h.frame();
        }

        h.app.state.audio.shutdown();
    }

    struct OverlayHarness(BlmApp);

    impl cpui::App for OverlayHarness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            self.0.render_desktop_lyrics_window(ui);
        }
    }

    #[test]
    fn test_desktop_lyrics_offset_controls_adjust_and_reset() {
        let _guard = lock_ui_lang_test();
        let (_, dark) = theme::build_themes(ThemePreset::Classic);
        let mut h = Harness::with(
            Setup::new().size(720.0, 122.0).theme(dark),
            OverlayHarness(sample_app_with_lyrics()),
        );
        h.frame();
        assert_eq!(h.app.0.state.current_lyric_offset(), 0.0);

        h.click(Role::Button, "+0.5");
        assert!((h.app.0.state.current_lyric_offset() - 0.5).abs() < 1e-6);
        h.click(Role::Button, "-0.5");
        assert_eq!(h.app.0.state.current_lyric_offset(), 0.0);
        h.click(Role::Button, "+0.5");
        h.click(Role::Button, "+0.5");
        assert!((h.app.0.state.current_lyric_offset() - 1.0).abs() < 1e-6);
        h.click(Role::Button, "偏移 +1.0 秒");
        assert_eq!(h.app.0.state.current_lyric_offset(), 0.0);

        h.app.0.state.audio.shutdown();
    }

    #[test]
    fn test_playlists_page_pins_favorites_system_playlist() {
        let _guard = lock_ui_lang_test();
        let mut app = sample_app_with_lyrics();
        let mut fav = app.state.current_track.clone().expect("current track");
        fav.bvid = "BV1fav000001".to_string();
        fav.cid = 777001;
        fav.title = "置顶喜欢的歌曲".to_string();
        fav.raw_title = fav.title.clone();
        app.state.toggle_favorite(fav);
        app.state.active_tab = NavTab::Playlists;
        app.state.playlist_selection = crate::state::PlaylistSelection::Favorites;
        let mut h = new_harness(app);

        // Even with no local playlists, Liked Songs is shown as a pinned system playlist.
        assert!(h.find(Role::Heading, "我喜欢的音乐").is_some());
        assert!(h.find(Role::Button, "新建歌单").is_some());
        assert!(h.find(Role::Button, "导入 B 站收藏夹").is_some());
        assert!(h.find(Role::Button, "播放全部").is_some());
        assert!(h.find(Role::Button, "重命名").is_none());
        assert!(h.find(Role::Button, "删除歌单").is_none());
        assert!(h.find(Role::Button, "取消喜欢").is_some());

        // One-tap heart toggle still removes the track from Liked Songs.
        h.click(Role::Button, "取消喜欢");
        h.frame();
        assert!(h.app.state.persisted.favorites.is_empty());
        assert!(h.find(Role::Heading, "我喜欢的音乐").is_some());
        assert!(h.find(Role::Button, "播放全部").is_none());

        // Creating a playlist selects it; the pinned system playlist remains available.
        h.click(Role::Button, "新建歌单");
        h.type_text("Local Mix");
        h.key(Key::Enter);
        h.frame();
        assert_eq!(h.app.state.persisted.playlists.len(), 1);
        assert_eq!(
            h.app.state.playlist_selection,
            crate::state::PlaylistSelection::Playlist(
                h.app.state.persisted.playlists[0].id.clone()
            )
        );
        assert!(h.find(Role::Heading, "Local Mix").is_some());
        assert!(h.find(Role::Button, "重命名").is_some());

        // Selecting the pinned system playlist returns to Liked Songs without edit actions.
        h.app.state.playlist_selection = crate::state::PlaylistSelection::Favorites;
        h.frame();
        assert!(h.find(Role::Heading, "我喜欢的音乐").is_some());
        assert!(h.find(Role::Button, "重命名").is_none());

        h.app.state.audio.shutdown();
    }

    #[test]
    fn test_ui_remove_from_linked_playlist_confirms_and_removes() {
        let _guard = lock_ui_lang_test();
        let mut app = sample_app_with_lyrics();
        let track = app.state.current_track.clone().expect("current track");
        std::sync::Arc::make_mut(&mut app.state.persisted.playlists).push(
            crate::models::Playlist {
                id: "linked_pl".to_string(),
                name: "Linked Mix".to_string(),
                tracks: vec![track],
                created_at: 1,
                linked_fav_id: Some(4242),
            },
        );
        app.state.active_tab = NavTab::Playlists;
        app.state.playlist_selection =
            crate::state::PlaylistSelection::Playlist("linked_pl".to_string());
        let mut h = new_harness(app);

        // Removing a track from a linked playlist asks for confirmation first.
        h.click(Role::Button, "移除");
        h.frame();
        assert!(h.app.remove_linked_track_target.is_some());
        assert!(h.find(Role::Heading, "从 B 站收藏夹移除曲目？").is_some());
        assert_eq!(h.app.state.persisted.playlists[0].tracks.len(), 1);

        // Confirming removes it from the local playlist (remote sync needs login).
        let confirm = h
            .all(Role::Button)
            .into_iter()
            .rfind(|el| el.name() == Some("移除"))
            .expect("dialog confirm button");
        let center = confirm.center();
        h.click_at(center);
        h.frame();
        assert!(h.app.remove_linked_track_target.is_none());
        assert!(h.app.state.persisted.playlists[0].tracks.is_empty());

        h.app.state.audio.shutdown();
    }

    #[test]
    fn test_ui_now_playing_lyrics_not_clipped_and_pages_render() {
        let _guard = lock_ui_lang_test();
        let mut app = sample_app_with_lyrics();
        let (light, dark) = theme::build_themes(ThemePreset::Classic);

        let mut target = cpui::Offscreen::new(1220.0, 780.0, 1.0).expect("offscreen");
        let mut ctx = cpui::Context::new(dark);
        ctx.set_themes(light, dark);
        ctx.set_appearance(Appearance::Dark);
        ctx.set_keymap(actions::build_keymap(""));

        // 0. Discover — Segmented tabs + Virtualized `ui.list` with scrollbar_gutter
        app.state.active_tab = NavTab::Discover;
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let snap_disc = target.snapshot();
        dump_snapshot(snap_disc, "01_discover.png");
        let disc_rows_bright = count_bright_pixels(snap_disc, 260, 160, 1180, 620, 80);
        assert!(
            disc_rows_bright > 800,
            concat!(
                "Discover virtualized list appears empty/collapsed ",
                "(only {} bright pixels)"
            ),
            disc_rows_bright
        );

        // 1. Now Playing — Focused Synced Lyrics
        app.state.active_tab = NavTab::NowPlaying;
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let snap_np = target.snapshot();
        dump_snapshot(snap_np, "02_now_playing_lyrics.png");
        let lyric_body_bright = count_bright_pixels(snap_np, 620, 150, 1180, 520, 90);
        assert!(
            lyric_body_bright > 400,
            concat!(
                "Now Playing right lyrics body appears collapsed/clipped ",
                "(only {} bright pixels)"
            ),
            lyric_body_bright
        );

        // 2. Now Playing — Virtualized Full Lyrics View
        app.state.lyric_full_view = true;
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let snap_full = target.snapshot();
        dump_snapshot(snap_full, "03_now_playing_full_lyrics.png");
        let full_body_bright = count_bright_pixels(snap_full, 620, 150, 1180, 520, 90);
        assert!(
            full_body_bright > 400,
            concat!(
                "Now Playing full lyrics body appears collapsed/clipped ",
                "(only {} bright pixels)"
            ),
            full_body_bright
        );

        // 3. Now Playing — Manual Match Modal Dialog (virtualized list)
        app.state.lyric_full_view = false;
        app.state.lyric_manual_open = true;
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        dump_snapshot(target.snapshot(), "04_lyric_match_dialog.png");
        app.state.lyric_manual_open = false;

        // 4. Settings Page (ui.card + ui.segmented + ui.combobox + ui.number_input + ui.kbd)
        app.state.active_tab = NavTab::Settings;
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        dump_snapshot(target.snapshot(), "05_settings.png");

        // 5. Mini Player (CPUI Pin/Expand icons)
        app.mini_mode = true;
        let mut mini_target = cpui::Offscreen::new(420.0, 178.0, 1.0).expect("mini offscreen");
        let mut mini_ctx = cpui::Context::new(dark);
        mini_ctx.set_themes(light, dark);
        mini_ctx.set_appearance(Appearance::Dark);
        mini_ctx.set_keymap(actions::build_keymap(""));
        mini_ctx.frame(&mut mini_target, &mut app);
        mini_ctx.frame(&mut mini_target, &mut app);
        dump_snapshot(mini_target.snapshot(), "06_mini_player.png");
        app.mini_mode = false;

        // 6. Desktop Floating Lyrics Overlay under Light + Monochrome
        app.state.persisted.settings.dark_mode = false;
        app.state.persisted.settings.theme_preset = ThemePreset::Monochrome;
        let mut ov_target =
            cpui::Offscreen::new_transparent(720.0, 114.0, 1.0).expect("overlay offscreen");
        let mut ov_ctx = cpui::Context::new(dark);
        ov_ctx.set_appearance(Appearance::Dark);
        let mut harness = OverlayHarness(app);
        ov_ctx.frame(&mut ov_target, &mut harness);
        ov_ctx.frame(&mut ov_target, &mut harness);
        let snap_ov = ov_target.snapshot();
        dump_snapshot(snap_ov, "07_desktop_lyrics_overlay.png");
        let ov_bright = count_bright_pixels(snap_ov, 80, 35, 640, 105, 140);
        assert!(
            ov_bright > 150,
            concat!(
                "Desktop floating lyrics text should be bright & legible even in ",
                "Light+Monochrome (got {} bright pixels)"
            ),
            ov_bright
        );

        harness.0.state.audio.shutdown();
    }

    #[test]
    fn test_ui_pass4_regressions() {
        let _guard = lock_ui_lang_test();
        let mut h = new_harness(sample_app_with_lyrics());
        h.app.state.persisted.settings.language = AppLanguage::ZhCn;

        // 1. Duplicate (bvid, cid, page) items in queue & discover lists must not panic row_key
        let dup_track = h.app.state.queue[0].clone();
        h.app.state.queue.push(dup_track);
        h.app.state.active_tab = NavTab::Queue;
        h.frame();

        if let Some(first_disc) = h.app.state.discover_items.first().cloned() {
            h.app.state.discover_items.push(first_disc);
        }
        h.app.state.active_tab = NavTab::Discover;
        h.frame();

        // 2. Progress drag seek_preview is cleared on release when slider is not pressed
        h.app.seek_preview = Some((h.app.state.queue[0].unique_key(), 42.0));
        h.frame();
        assert!(h.app.seek_preview.is_none());

        // 3. Export Bilibili Fav dialog: Submit is disabled on empty NewFolder name and mode
        // switch clears `err`.
        h.app.state.set_test_user(crate::models::BiliUser {
            mid: 1,
            uname: "tester".to_string(),
            face: String::new(),
            is_vip: false,
        });
        h.app.export_bili_playlist = Some(("pl_1".to_string(), "Test PL".to_string()));
        h.app.export_bili_mode = ExportBiliMode::NewFolder;
        h.app.export_bili_new_name.clear();
        h.app.export_bili_err = "old error".to_string();
        h.frame();
        let submit_btn = h
            .find(Role::Button, "开始导出")
            .expect("export submit button");
        h.click_at(submit_btn.center());
        // Disabled button ignores click: dialog remains open and error does not come from the
        // button click.
        assert!(h.app.export_bili_playlist.is_some());

        let click_seg_item = |harness: &mut cpui_test::Harness<BlmApp>, label: &str| {
            let pos = [Role::RadioButton, Role::Tab, Role::Button, Role::Label]
                .into_iter()
                .find_map(|role| harness.find(role, label))
                .expect("segmented item")
                .center();
            harness.click_at(pos);
        };

        click_seg_item(&mut h, "导出到已有收藏夹");
        h.frame();
        assert!(h.app.export_bili_err.is_empty());
        h.key(Key::Escape);
        h.frame();

        // 4. QR/Cookie login modal: closing clears cookie draft and status, and disables QR poll
        // on the Cookie tab.
        h.app.state.start_qr_login();
        h.frame();
        assert!(h.app.state.qr_poll_active);
        click_seg_item(&mut h, "高级：Cookie 导入");
        h.frame();
        assert!(!h.app.state.qr_poll_active);
        h.app.state.cookie_login_input = "SESSDATA=secret".to_string();
        h.app.state.cookie_login_status = "bad cookie".to_string();
        h.click(Role::Button, "取消");
        h.frame();
        assert!(!h.app.state.qr_modal_open);
        assert!(h.app.state.cookie_login_input.is_empty());
        assert!(h.app.state.cookie_login_status.is_empty());

        // 5. Desktop lyrics overlay updates applied_overlay_text_scale live and resets on close
        let (_, dark) = theme::build_themes(ThemePreset::Classic);
        let mut ov_target =
            cpui::Offscreen::new_transparent(720.0, 122.0, 1.0).expect("overlay offscreen");
        let mut ov_ctx = cpui::Context::new(dark);
        ov_ctx.set_appearance(Appearance::Dark);
        h.app.state.persisted.settings.text_scale = 1.25;
        let mut harness = OverlayHarness(h.app);
        ov_ctx.frame(&mut ov_target, &mut harness);
        assert!((harness.0.applied_overlay_text_scale - 1.25).abs() < 0.01);
        harness.0.toggle_desktop_lyrics();
        harness.0.toggle_desktop_lyrics();
        assert_eq!(harness.0.applied_overlay_text_scale, 0.0);

        harness.0.state.audio.shutdown();
    }

    #[test]
    fn test_ui_pass5_modal_isolation_and_narrow_layout() {
        let _guard = lock_ui_lang_test();
        let (_, dark) = theme::build_themes(ThemePreset::Classic);
        let mut h = Harness::with(
            Setup::new().size(700.0, 600.0).theme(dark),
            sample_app_with_lyrics(),
        );
        h.ctx.set_keymap(actions::build_keymap(""));
        h.frame();

        // 1. Open modal blocks global shortcuts (Ctrl+M mute, Ctrl+Shift+M mini)
        h.app.create_playlist_open = true;
        h.frame();
        let was_muted = h.app.state.muted;
        h.shortcut(Shortcut::command('m'));
        assert_eq!(h.app.state.muted, was_muted);
        h.shortcut(Shortcut::command('m').shift());
        assert!(!h.app.mini_mode);
        h.key(Key::Escape);
        assert!(!h.app.create_playlist_open);

        // 2. `close_login_modal` bumps `qr_request_id` and clears `qr_session`;
        // `toggle_mini_mode` clears dialog drafts.
        h.app.state.start_qr_login();
        let req_before = h.app.state.qr_request_id;
        h.app.state.qr_session = Some(crate::bili::auth::QrSession {
            qrcode_key: "k".to_string(),
            png_bytes: Vec::new(),
        });
        h.app.state.close_login_modal();
        assert_ne!(h.app.state.qr_request_id, req_before);
        assert!(h.app.state.qr_session.is_none());

        h.app.state.cookie_login_input = "SESSDATA=stale".to_string();
        h.app.dialog_new_playlist = "draft".to_string();
        h.app.dialog_add_playlist_err = "err".to_string();
        h.app.toggle_mini_mode();
        assert!(h.app.state.cookie_login_input.is_empty());
        assert!(h.app.dialog_new_playlist.is_empty());
        assert!(h.app.dialog_add_playlist_err.is_empty());
        h.app.toggle_mini_mode();

        // 3. Narrow 700x600 window renders NowPlaying, Playlists, and Settings without
        // collapsing controls.
        for tab in [NavTab::NowPlaying, NavTab::Playlists, NavTab::Settings] {
            h.app.state.active_tab = tab;
            h.frame();
        }
        assert!(h.find(Role::Slider, "播放进度").is_some());

        h.app.state.audio.shutdown();
    }

    #[test]
    fn test_ui_download_delete_confirmation() {
        let _guard = lock_ui_lang_test();
        let mut h = new_harness(sample_app_with_lyrics());
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "blm-rs-dl-delete-{}-{stamp}.m4a",
            std::process::id()
        ));
        std::fs::write(&path, b"fake audio").unwrap();
        let record = crate::models::DownloadRecord {
            key: "BV1xx411c7mD:987654".to_string(),
            bvid: "BV1xx411c7mD".to_string(),
            aid: 1,
            cid: 987654,
            page: 1,
            title: "Song".to_string(),
            raw_title: "Song".to_string(),
            artist: "Artist".to_string(),
            artist_mid: 2,
            cover_url: String::new(),
            duration_secs: 180,
            part_title: None,
            file_name: path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap()
                .to_string(),
            file_path: path.to_string_lossy().into_owned(),
            quality_label: "1080P".to_string(),
            size_bytes: 10,
            downloaded_at: 1,
        };
        std::sync::Arc::make_mut(&mut h.app.state.persisted.downloads).push(record);
        h.app.state.active_tab = NavTab::Downloads;
        h.frame();

        // Clicking the row trash button must open the confirmation dialog (not clear the target).
        h.click(Role::Button, "删除");
        h.frame();
        assert!(h.app.delete_download_target.is_some());
        assert_eq!(h.app.state.persisted.downloads.len(), 1);
        assert!(h.find(Role::Button, "删除").is_some());

        // Confirming deletes both the record (after the background task reports back) and file.
        h.click(Role::Button, "删除");
        h.frame();
        assert!(h.app.delete_download_target.is_none());
        for _ in 0..100 {
            if h.app.state.persisted.downloads.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            h.frame();
        }
        assert!(h.app.state.persisted.downloads.is_empty());
        assert!(!path.exists());

        h.app.state.audio.shutdown();
    }

    fn scroll_shortcut_row_into_view(h: &mut Harness<BlmApp>, label: &str) {
        for _ in 0..60 {
            let el = h.find(Role::Label, label).expect("shortcut row label");
            let r = el.rect();
            let cy = r.y + r.h / 2.0;
            if (180.0..=520.0).contains(&cy) {
                return;
            }
            let dy = if cy < 180.0 { -140.0 } else { 140.0 };
            h.scroll_at((700.0, 320.0), 0.0, dy);
        }
        panic!("could not scroll shortcut row {label:?} into view");
    }

    fn click_shortcut_row_button(h: &mut Harness<BlmApp>, label: &str, button_name: &str) {
        scroll_shortcut_row_into_view(h, label);
        let row_label = h.find(Role::Label, label).expect("shortcut row label");
        let lr = row_label.rect();
        let ly = lr.y + lr.h / 2.0;
        let target = h
            .all(Role::Button)
            .into_iter()
            .filter(|button| button.name() == Some(button_name))
            .filter_map(|button| {
                let r = button.rect();
                let cx = r.x + r.w / 2.0;
                let cy = r.y + r.h / 2.0;
                ((cy - ly).abs() < 10.0 && cx > lr.x + 20.0).then_some((cx, button.center()))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, center)| center)
            .unwrap_or_else(|| panic!("button {button_name:?} for row {label:?} not found"));
        assert!((0.0..1220.0).contains(&target.0) && (0.0..780.0).contains(&target.1));
        h.click_at(target);
        h.frame();
    }

    #[test]
    fn test_settings_shortcut_recording() {
        let _guard = lock_ui_lang_test();
        let mut h = new_harness(sample_app_with_lyrics());
        h.app.state.active_tab = NavTab::Settings;
        h.frame();

        // 1. Disabling a shortcut removes only the key binding; the UI button still triggers it.
        click_shortcut_row_button(&mut h, "静音切换", "禁用");
        assert_eq!(
            h.app.state.persisted.settings.keymap_overrides,
            "toggle_mute =\n"
        );
        let muted = h.app.state.muted;
        h.shortcut(Shortcut::command('m'));
        assert_eq!(h.app.state.muted, muted);
        h.click(Role::Button, "静音");
        assert_eq!(h.app.state.muted, !muted);

        // 2. Recording a new shortcut replaces the binding and applies immediately.
        click_shortcut_row_button(&mut h, "静音切换", "修改");
        assert_eq!(h.app.shortcut_capture, Some(actions::AppAction::ToggleMute));
        h.shortcut(Shortcut::command('k'));
        assert_eq!(h.app.shortcut_capture, None);
        assert_eq!(
            h.app.state.persisted.settings.keymap_overrides,
            "toggle_mute = mod-k\n"
        );
        let muted = h.app.state.muted;
        h.shortcut(Shortcut::command('m'));
        assert_eq!(h.app.state.muted, muted);
        h.shortcut(Shortcut::command('k'));
        assert_eq!(h.app.state.muted, !muted);

        // 3. A conflicting shortcut is rejected, keeps capture active, and does not trigger the
        //    owning action or any other global action.
        click_shortcut_row_button(&mut h, "搜索 / BV 直达", "修改");
        assert_eq!(
            h.app.shortcut_capture,
            Some(actions::AppAction::FocusSearch)
        );
        h.shortcut(Shortcut::command('k'));
        assert_eq!(
            h.app.shortcut_capture,
            Some(actions::AppAction::FocusSearch)
        );
        assert_eq!(
            h.app.shortcut_conflict,
            Some(actions::ShortcutConflict {
                action: actions::AppAction::FocusSearch,
                shortcut: Shortcut::parse("mod-k").unwrap(),
                owner: actions::AppAction::ToggleMute,
            })
        );
        assert_eq!(h.app.state.active_tab, NavTab::Settings);
        assert_eq!(
            h.app.state.persisted.settings.keymap_overrides,
            "toggle_mute = mod-k\n"
        );
        assert!(
            h.all(Role::Label).iter().any(|label| {
                label
                    .name()
                    .is_some_and(|name| name.contains("静音切换") && name.contains("已被"))
            }),
            "conflict message should be visible"
        );

        // 4. Esc cancels capture without touching the bindings.
        h.key(Key::Escape);
        assert_eq!(h.app.shortcut_capture, None);
        assert_eq!(h.app.shortcut_conflict, None);
        assert_eq!(
            h.app.state.persisted.settings.keymap_overrides,
            "toggle_mute = mod-k\n"
        );

        // 5. Restore puts the action's defaults back and drops the override.
        click_shortcut_row_button(&mut h, "静音切换", "恢复");
        assert_eq!(h.app.state.persisted.settings.keymap_overrides, "");
        let muted = h.app.state.muted;
        h.shortcut(Shortcut::command('m'));
        assert_eq!(h.app.state.muted, !muted);

        // 6. Global reset clears all overrides.
        click_shortcut_row_button(&mut h, "切换桌面歌词", "禁用");
        assert_eq!(
            h.app.state.persisted.settings.keymap_overrides,
            "toggle_desktop_lyrics =\n"
        );
        let lyrics_before = h.app.desktop_lyrics_open;
        h.shortcut(Shortcut::command('l'));
        assert_eq!(h.app.desktop_lyrics_open, lyrics_before);
        h.scroll_at((700.0, 320.0), 0.0, -2000.0);
        h.click(Role::Button, "恢复默认");
        h.frame();
        assert_eq!(h.app.state.persisted.settings.keymap_overrides, "");
        assert!(h.app.shortcut_capture.is_none());
        assert!(h.app.shortcut_conflict.is_none());
        h.shortcut(Shortcut::command('l'));
        assert_eq!(h.app.desktop_lyrics_open, !lyrics_before);

        h.app.state.audio.shutdown();
    }
}
