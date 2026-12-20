//! Modal dialogs: close confirmation, playlist CRUD, guest Bilibili favorite import,
//! multi-method login (QR + Cookie/SESSDATA), add-to-playlist, chart period picker, delete
//! download, and manual lyrics match.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use cpui::i18n::Message;
use cpui::{Align, ButtonVariant, Color, CursorIcon, IconName, Response, Ui, t};

use crate::models::{CloseAction, DisplayDuration};
use crate::state::ExportBiliTarget;
use crate::ui::theme::hover_bg;
use crate::ui::widgets::loading_spinner_py;
use crate::ui::{BlmApp, ExportBiliMode, LoginMethod};

fn sync_dialog(ui: &mut Ui<'_>, id: &str, open: bool) {
    let currently_open = ui.is_dialog_open(id);
    if open && !currently_open {
        ui.open_dialog(id);
    } else if !open && currently_open {
        ui.close_dialog(id);
    }
}

fn sync_and_check_dismiss(ui: &mut Ui<'_>, id: &str, open: &mut bool) -> bool {
    if ui.dialog_dismissed(id) {
        *open = false;
        return false;
    }
    sync_dialog(ui, id, *open);
    *open
}

struct TextPromptSpec<'a> {
    id: &'a str,
    title: Message<'a>,
    field_label: Message<'a>,
    description: Option<Message<'a>>,
    placeholder: Message<'a>,
    confirm_label: Message<'a>,
    confirm_icon: IconName,
    input_icon: Option<IconName>,
    loading: bool,
    open: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextPromptEvent {
    None,
    Submitted,
    Dismissed,
}

fn render_text_prompt_dialog(
    ui: &mut Ui<'_>,
    spec: TextPromptSpec<'_>,
    draft: &mut String,
    err: &mut String,
) -> (TextPromptEvent, Option<Response>) {
    let mut is_open = spec.open;
    if !sync_and_check_dismiss(ui, spec.id, &mut is_open) {
        err.clear();
        return if spec.open {
            (TextPromptEvent::Dismissed, None)
        } else {
            (TextPromptEvent::None, None)
        };
    }

    let mut cancelled = false;
    let mut submitted = false;
    let mut submit_resp: Option<Response> = None;
    ui.dialog(spec.id).title(spec.title).children(|ui| {
        ui.column().w_fill().gap(12).py(4).children(|ui| {
            let err_opt = (!err.is_empty()).then_some(err.as_str());
            let mut field = ui.field(spec.field_label).required();
            if let Some(desc) = spec.description {
                field = field.description(desc);
            }
            let input_resp = field.when_some(err_opt, |f, e| f.error(e)).children(|ui| {
                let mut input = ui
                    .text_input(draft)
                    .placeholder(spec.placeholder)
                    .autofocus()
                    .clearable()
                    .w_fill();
                if let Some(ic) = spec.input_icon {
                    input = input.icon(ic);
                }
                input.response()
            });
            ui.row().w_fill().justify_end().gap(8).children(|ui| {
                if ui.button(t!("common-cancel")).ghost().clicked() {
                    cancelled = true;
                }
                let confirm_clicked = ui
                    .button(spec.confirm_label)
                    .primary()
                    .icon(spec.confirm_icon)
                    .loading(spec.loading)
                    .disabled(spec.loading)
                    .clicked();
                if (!spec.loading && input_resp.submitted()) || confirm_clicked {
                    submitted = true;
                    submit_resp = Some(input_resp);
                }
            });
        });
    });

    if cancelled || ui.dialog_dismissed(spec.id) {
        err.clear();
        ui.close_dialog(spec.id);
        (TextPromptEvent::Dismissed, None)
    } else if submitted {
        (TextPromptEvent::Submitted, submit_resp)
    } else {
        (TextPromptEvent::None, None)
    }
}

impl BlmApp {
    fn restore_mini_size_if_expanded(&mut self, ui: &mut Ui<'_>) {
        if self.mini_expanded_for_close {
            self.mini_expanded_for_close = false;
            if self.mini_mode {
                let _ = self.pending_resize.take();
                let (mw, mh) = self.mini_window_size();
                ui.set_window_size(mw, mh);
            }
        }
    }

    pub(super) fn render_close_confirm_dialog(&mut self, ui: &mut Ui<'_>) {
        if !sync_and_check_dismiss(ui, "close_confirm", &mut self.close_confirm_open) {
            self.restore_mini_size_if_expanded(ui);
            return;
        }

        ui.dialog("close_confirm")
            .title(t!("dialog-close-title"))
            .children(|ui| {
                ui.column().w_fill().gap(14).py(4).children(|ui| {
                    ui.text(t!("dialog-close-desc")).text_sm().w_fill();
                    ui.checkbox(&mut self.close_dont_ask, t!("dialog-close-remember"));

                    ui.row()
                        .w_fill()
                        .justify_end()
                        .gap(8)
                        .items_center()
                        .children(|ui| {
                            if ui.button(t!("common-cancel")).ghost().clicked() {
                                self.close_confirm_open = false;
                                self.restore_mini_size_if_expanded(ui);
                                ui.close_dialog("close_confirm");
                            }
                            if ui
                                .button(t!("dialog-close-quit"))
                                .outline()
                                .icon(IconName::Power)
                                .clicked()
                            {
                                if self.close_dont_ask {
                                    self.state.persisted.settings.close_action = CloseAction::Quit;
                                    self.state.save_persisted();
                                }
                                self.close_confirm_open = false;
                                self.mini_expanded_for_close = false;
                                self.prepare_quit();
                                ui.close_dialog("close_confirm");
                                ui.quit();
                            }
                            if ui.button(t!("dialog-close-minimize")).primary().clicked() {
                                if self.close_dont_ask {
                                    self.state.persisted.settings.close_action =
                                        CloseAction::MinimizeToTray;
                                    self.state.save_persisted();
                                }
                                self.close_confirm_open = false;
                                self.restore_mini_size_if_expanded(ui);
                                ui.close_dialog("close_confirm");
                                self.hide_to_tray(ui);
                            }
                        });
                });
            });

        if ui.dialog_dismissed("close_confirm") {
            self.close_confirm_open = false;
            self.restore_mini_size_if_expanded(ui);
        }
    }

    pub(super) fn render_dialogs(&mut self, ui: &mut Ui<'_>) {
        self.render_close_confirm_dialog(ui);
        self.render_playlist_dialogs(ui);
        self.render_download_delete_dialog(ui);
        self.render_clear_history_confirm_dialog(ui);
        self.render_clear_queue_confirm_dialog(ui);
        self.render_logout_confirm_dialog(ui);
        self.render_unlink_bili_confirm_dialog(ui);
        self.render_remove_linked_track_dialog(ui);
        self.render_import_fav_dialog(ui);
        self.render_login_dialog(ui);
        self.render_add_to_playlist_dialog(ui);
        self.render_export_bili_dialog(ui);
        self.render_period_picker_dialog(ui);
        self.render_lyric_match_dialog(ui);
    }

    fn render_clear_history_confirm_dialog(&mut self, ui: &mut Ui<'_>) {
        if !self.clear_history_confirm_open {
            return;
        }
        let count = self.state.persisted.history.len() as i64;
        let confirmed = ui
            .alert_dialog("clear_history", t!("dialog-clear-history-title"))
            .description(t!("dialog-clear-history-desc", count = count))
            .confirm(t!("history-clear"))
            .danger()
            .confirmed();
        if confirmed {
            Arc::make_mut(&mut self.state.persisted.history).clear();
            self.state.flush_history_now();
            self.state
                .set_toast(t!("toast-history-cleared").to_string());
            self.clear_history_confirm_open = false;
        } else if !ui.is_dialog_open("clear_history") {
            self.clear_history_confirm_open = false;
        }
    }

    fn render_clear_queue_confirm_dialog(&mut self, ui: &mut Ui<'_>) {
        if !self.clear_queue_confirm_open {
            return;
        }
        let count = self.state.queue.len() as i64;
        let confirmed = ui
            .alert_dialog("clear_queue", t!("dialog-clear-queue-title"))
            .description(t!("dialog-clear-queue-desc", count = count))
            .confirm(t!("queue-clear"))
            .danger()
            .confirmed();
        if confirmed {
            self.state.clear_queue();
            self.clear_queue_confirm_open = false;
        } else if !ui.is_dialog_open("clear_queue") {
            self.clear_queue_confirm_open = false;
        }
    }

    fn render_logout_confirm_dialog(&mut self, ui: &mut Ui<'_>) {
        if !self.logout_confirm_open {
            return;
        }
        if self.state.user.is_none() {
            self.logout_confirm_open = false;
            // The account may have expired while the confirm dialog was visible; close the CPUI
            // dialog so it does not linger as an open dialog id behind a cleared modal flag.
            ui.close_dialog("logout_confirm");
            return;
        }
        let name = self
            .state
            .user
            .as_ref()
            .map(|u| u.uname.clone())
            .unwrap_or_default();
        let confirmed = ui
            .alert_dialog("logout_confirm", t!("dialog-logout-title"))
            .description(t!("dialog-logout-desc", name = name.as_str()))
            .confirm(t!("account-logout"))
            .danger()
            .confirmed();
        if confirmed {
            self.state.logout();
            self.logout_confirm_open = false;
        } else if !ui.is_dialog_open("logout_confirm") {
            self.logout_confirm_open = false;
        }
    }

    fn render_unlink_bili_confirm_dialog(&mut self, ui: &mut Ui<'_>) {
        let mut confirmed_id: Option<String> = None;
        let mut clear_target = false;
        if let Some((ref pl_id, ref pl_name)) = self.unlink_playlist_target {
            let confirmed = ui
                .alert_dialog("unlink_bili_playlist", t!("dialog-unlink-bili-title"))
                .description(t!("dialog-unlink-bili-desc", name = pl_name.as_str()))
                .confirm(t!("playlists-bili-unlink-btn"))
                .danger()
                .confirmed();
            if confirmed {
                confirmed_id = Some(pl_id.clone());
                clear_target = true;
            } else if !ui.is_dialog_open("unlink_bili_playlist") {
                clear_target = true;
            }
        }
        if let Some(pl_id) = confirmed_id {
            self.state.unlink_playlist_from_bili(&pl_id);
        }
        if clear_target {
            self.unlink_playlist_target = None;
        }
    }

    fn render_remove_linked_track_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some((pl_id, track_key, title)) = self.remove_linked_track_target.clone() else {
            return;
        };
        let confirmed = ui
            .alert_dialog(
                "remove_linked_track",
                t!("dialog-remove-linked-track-title"),
            )
            .description(t!("dialog-remove-linked-track-desc", name = title.as_str()))
            .confirm(t!("common-remove"))
            .danger()
            .confirmed();
        if confirmed {
            let idx = self
                .state
                .persisted
                .playlists
                .iter()
                .find(|p| p.id == pl_id)
                .and_then(|p| p.tracks.iter().position(|t| t.unique_key() == track_key));
            if let Some(idx) = idx {
                self.state.remove_track_from_playlist(&pl_id, idx);
            }
            self.remove_linked_track_target = None;
        } else if !ui.is_dialog_open("remove_linked_track") {
            self.remove_linked_track_target = None;
        }
    }

    fn render_download_delete_dialog(&mut self, ui: &mut Ui<'_>) {
        let mut confirmed_key: Option<String> = None;
        let mut clear_target = false;
        if let Some((ref key, ref title)) = self.delete_download_target {
            let confirmed = ui
                .alert_dialog("delete_download", t!("dialog-delete-download-title"))
                .description(t!("dialog-delete-download-desc", name = title.as_str()))
                .confirm(t!("common-delete"))
                .danger()
                .confirmed();
            if confirmed {
                confirmed_key = Some(key.clone());
                clear_target = true;
            } else if !ui.is_dialog_open("delete_download") {
                clear_target = true;
            }
        }
        if let Some(key) = confirmed_key {
            self.state.delete_download(&key);
        }
        if clear_target {
            self.delete_download_target = None;
        }
    }

    fn render_playlist_dialogs(&mut self, ui: &mut Ui<'_>) {
        // Delete Playlist Danger Alert Dialog (native `ui.alert_dialog`)
        let mut confirmed_delete_id: Option<String> = None;
        let mut clear_delete_target = false;
        if let Some((ref pl_id, ref pl_name)) = self.delete_playlist_target {
            let confirmed = ui
                .alert_dialog("delete_playlist", t!("dialog-delete-playlist-title"))
                .description(t!("dialog-delete-playlist-desc", name = pl_name.as_str()))
                .confirm(t!("playlists-delete-btn"))
                .danger()
                .confirmed();
            if confirmed {
                confirmed_delete_id = Some(pl_id.clone());
                clear_delete_target = true;
            } else if !ui.is_dialog_open("delete_playlist") {
                clear_delete_target = true;
            }
        }
        if let Some(pl_id) = confirmed_delete_id {
            self.state.delete_playlist(&pl_id);
        }
        if clear_delete_target {
            self.delete_playlist_target = None;
        }

        // Create Playlist Dialog
        let (create_evt, create_input_resp) = render_text_prompt_dialog(
            ui,
            TextPromptSpec {
                id: "create_playlist",
                title: t!("dialog-create-playlist-title"),
                field_label: t!("dialog-create-playlist-desc"),
                description: None,
                placeholder: t!("playlists-new-placeholder"),
                confirm_label: t!("common-confirm"),
                confirm_icon: IconName::Check,
                input_icon: None,
                loading: false,
                open: self.create_playlist_open,
            },
            &mut self.state.new_playlist_name,
            &mut self.create_playlist_err,
        );
        match create_evt {
            TextPromptEvent::Submitted => {
                let name = self.state.new_playlist_name.clone();
                if self.state.create_playlist(name) {
                    self.create_playlist_open = false;
                    self.create_playlist_err.clear();
                    ui.close_dialog("create_playlist");
                } else {
                    self.create_playlist_err = t!("dialog-create-playlist-empty-err").to_string();
                    if let Some(resp) = create_input_resp {
                        ui.focus(&resp);
                    }
                }
            }
            TextPromptEvent::Dismissed => {
                self.create_playlist_open = false;
            }
            TextPromptEvent::None => {}
        }

        // Rename Playlist Dialog
        let (rename_evt, rename_input_resp) = render_text_prompt_dialog(
            ui,
            TextPromptSpec {
                id: "rename_playlist",
                title: t!("dialog-rename-playlist-title"),
                field_label: t!("dialog-rename-playlist-desc"),
                description: None,
                placeholder: t!("playlists-new-placeholder"),
                confirm_label: t!("common-confirm"),
                confirm_icon: IconName::Check,
                input_icon: None,
                loading: false,
                open: self.rename_playlist_id.is_some(),
            },
            &mut self.rename_playlist_draft,
            &mut self.rename_playlist_err,
        );
        match rename_evt {
            TextPromptEvent::Submitted => {
                if let Some(pl_id) = self.rename_playlist_id.clone() {
                    let draft = self.rename_playlist_draft.clone();
                    if self.state.rename_playlist(&pl_id, draft) {
                        self.rename_playlist_id = None;
                        self.rename_playlist_draft.clear();
                        self.rename_playlist_err.clear();
                        ui.close_dialog("rename_playlist");
                    } else {
                        self.rename_playlist_err =
                            t!("dialog-create-playlist-empty-err").to_string();
                        if let Some(resp) = rename_input_resp {
                            ui.focus(&resp);
                        }
                    }
                }
            }
            TextPromptEvent::Dismissed => {
                self.rename_playlist_id = None;
                self.rename_playlist_draft.clear();
            }
            TextPromptEvent::None => {}
        }
    }

    fn render_import_fav_dialog(&mut self, ui: &mut Ui<'_>) {
        let (fav_evt, fav_input_resp) = render_text_prompt_dialog(
            ui,
            TextPromptSpec {
                id: "import_bili_fav",
                title: t!("dialog-import-fav-title"),
                field_label: t!("playlists-bili-import-btn"),
                description: Some(t!("dialog-import-fav-desc")),
                placeholder: t!("playlists-bili-import-placeholder"),
                confirm_label: t!("bili-favs-fetch-btn"),
                confirm_icon: IconName::Download,
                input_icon: Some(IconName::Link),
                loading: self.state.fav_importing,
                open: self.import_fav_open,
            },
            &mut self.state.fav_import_input,
            &mut self.import_fav_err,
        );
        match fav_evt {
            TextPromptEvent::Submitted => match self.state.submit_public_fav_import() {
                Ok(()) => {
                    self.import_fav_open = false;
                    self.state.fav_import_input.clear();
                    self.import_fav_err.clear();
                    ui.close_dialog("import_bili_fav");
                }
                Err(err) => {
                    self.import_fav_err = err;
                    if let Some(resp) = fav_input_resp {
                        ui.focus(&resp);
                    }
                }
            },
            TextPromptEvent::Dismissed => {
                self.import_fav_open = false;
                self.state.fav_import_input.clear();
                self.import_fav_err.clear();
            }
            TextPromptEvent::None => {}
        }
    }

    fn render_login_dialog(&mut self, ui: &mut Ui<'_>) {
        if !sync_and_check_dismiss(ui, "qr_login", &mut self.state.qr_modal_open) {
            if self.state.qr_poll_active
                || self.state.qr_session.is_some()
                || !self.state.cookie_login_input.is_empty()
                || !self.state.cookie_login_status.is_empty()
            {
                self.state.close_login_modal();
            }
            self.login_method = LoginMethod::QrCode;
            return;
        }
        // Track the tab without reviving polling for an expired/failed QR: only an active
        // session (or a freshly started login, whose flag is already set) keeps polling on.
        if self.login_method == LoginMethod::QrCode {
            if self.state.qr_session.is_some() {
                self.state.qr_poll_active = true;
            }
        } else {
            self.state.qr_poll_active = false;
        }
        let qr_bmp = self.qr_bitmap();
        let cookie_busy = self.state.cookie_login_busy;
        let accent = ui.theme().accent;

        ui.dialog("qr_login")
            .title(t!("dialog-login-title"))
            .children(|ui| {
                ui.column().w_fill().gap(14).py(6).children(|ui| {
                    let prev_method = self.login_method;
                    if ui
                        .segmented(&mut self.login_method)
                        .small()
                        .w_fill()
                        .aria_label(t!("dialog-login-title"))
                        .children(|g| {
                            g.item(LoginMethod::QrCode, t!("dialog-login-tab-qr"));
                            g.item(LoginMethod::Cookie, t!("dialog-login-tab-cookie"));
                        })
                        && self.login_method == LoginMethod::QrCode
                        && prev_method != LoginMethod::QrCode
                        && self.state.qr_session.is_none()
                    {
                        self.state.start_qr_login();
                    }

                    match self.login_method {
                        LoginMethod::QrCode => {
                            ui.column().w_fill().items_center().gap(12).children(|ui| {
                                if let Some(ref bmp) = qr_bmp {
                                    ui.column()
                                        .p(12)
                                        .rounded_lg()
                                        .bg(Color::hex(0xFFFFFF))
                                        .children(|ui| {
                                            ui.image(bmp)
                                                .alt(t!("dialog-login-tab-qr"))
                                                .size(208, 208);
                                        });
                                } else {
                                    let fetching = self.state.qr_session.is_none()
                                        && self.state.qr_status_text
                                            == t!("status-qr-fetching").to_string();
                                    ui.column().size(208, 208).center().children(|ui| {
                                        if fetching {
                                            ui.spinner();
                                        } else {
                                            // Expired/failed codes have no session; show a retry
                                            // placeholder instead of an endless spinner.
                                            ui.empty(t!("dialog-login-refresh-qr"))
                                                .icon(IconName::Refresh);
                                        }
                                    });
                                }

                                ui.text(&self.state.qr_status_text)
                                    .text_sm()
                                    .font_medium()
                                    .text_color(accent);
                                ui.text(t!("dialog-login-qr-tip"))
                                    .text_size(12)
                                    .muted()
                                    .text_align(Align::Center);
                                ui.text(t!("dialog-login-qr-oauth-note"))
                                    .text_size(11)
                                    .muted()
                                    .text_align(Align::Center);

                                ui.row().gap(8).children(|ui| {
                                    if ui
                                        .button(t!("dialog-login-refresh-qr"))
                                        .outline()
                                        .icon(IconName::Refresh)
                                        .clicked()
                                    {
                                        self.state.start_qr_login();
                                    }
                                    if ui.button(t!("common-cancel")).ghost().clicked() {
                                        self.state.close_login_modal();
                                        self.login_method = LoginMethod::QrCode;
                                        ui.close_dialog("qr_login");
                                    }
                                });
                            });
                        }
                        LoginMethod::Cookie => {
                            ui.column().w_fill().gap(10).children(|ui| {
                                ui.text(t!("dialog-login-cookie-heading"))
                                    .text_sm()
                                    .font_medium();
                                ui.text(t!("dialog-login-cookie-steps"))
                                    .text_size(12)
                                    .muted();

                                if ui
                                    .button(t!("dialog-login-open-browser"))
                                    .outline()
                                    .small()
                                    .icon(IconName::ExternalLink)
                                    .clicked()
                                {
                                    self.state
                                        .open_external_url("https://passport.bilibili.com/login");
                                }

                                let submitted = ui
                                    .text_input(&mut self.state.cookie_login_input)
                                    .aria_label(t!("dialog-login-tab-cookie"))
                                    .placeholder(t!("dialog-login-cookie-placeholder"))
                                    .autofocus()
                                    .password()
                                    .revealable()
                                    .clearable()
                                    .w_fill()
                                    .submitted();

                                if !self.state.cookie_login_status.is_empty() {
                                    ui.text(&self.state.cookie_login_status).text_sm().muted();
                                }

                                ui.row().w_fill().justify_end().gap(8).children(|ui| {
                                    if ui.button(t!("common-cancel")).ghost().clicked() {
                                        self.state.close_login_modal();
                                        self.login_method = LoginMethod::QrCode;
                                        ui.close_dialog("qr_login");
                                    }
                                    let verify_clicked = ui
                                        .button(t!("dialog-login-verify-btn"))
                                        .primary()
                                        .icon(IconName::Check)
                                        .loading(cookie_busy)
                                        .disabled(cookie_busy)
                                        .clicked();
                                    if submitted || verify_clicked {
                                        self.state.submit_cookie_login();
                                    }
                                });
                            });
                        }
                    }
                });
            });

        if ui.dialog_dismissed("qr_login") {
            self.state.close_login_modal();
            self.login_method = LoginMethod::QrCode;
        }
    }

    fn render_add_to_playlist_dialog(&mut self, ui: &mut Ui<'_>) {
        let mut is_open = self.state.add_to_playlist_target.is_some();
        if !sync_and_check_dismiss(ui, "add_to_playlist", &mut is_open) {
            if self.state.add_to_playlist_target.is_some() {
                self.state.add_to_playlist_target = None;
                self.dialog_new_playlist.clear();
                self.dialog_add_playlist_err.clear();
            }
            return;
        }

        let clean = self.state.persisted.settings.clean_titles;
        if let Some(ref track) = self.state.add_to_playlist_target {
            let mut hasher = DefaultHasher::new();
            self.applied_lang_code.hash(&mut hasher);
            for b in track.bvid.bytes() {
                b.to_ascii_lowercase().hash(&mut hasher);
            }
            track.cid.hash(&mut hasher);
            track.page.hash(&mut hasher);
            for pl in self.state.persisted.playlists.iter() {
                pl.id.hash(&mut hasher);
                pl.name.hash(&mut hasher);
                pl.linked_fav_id.hash(&mut hasher);
                pl.tracks.len().hash(&mut hasher);
                if let Some(first) = pl.tracks.first() {
                    first.bvid.hash(&mut hasher);
                    first.cid.hash(&mut hasher);
                    first.page.hash(&mut hasher);
                }
                if let Some(last) = pl.tracks.last() {
                    last.bvid.hash(&mut hasher);
                    last.cid.hash(&mut hasher);
                    last.page.hash(&mut hasher);
                }
            }
            let sig = hasher.finish();
            if self.add_playlist_cache_sig != Some(sig) {
                self.add_playlist_cache_sig = Some(sig);
                self.add_playlist_cache.clear();
                self.add_playlist_cache
                    .reserve(self.state.persisted.playlists.len());
                for pl in self.state.persisted.playlists.iter() {
                    let exists = pl.tracks.iter().any(|t| t.same_item(track));
                    let synced = pl.linked_fav_id.is_some();
                    let count = pl.tracks.len() as i64;
                    let name = pl.name.as_str();
                    let label = match (exists, synced) {
                        (true, true) => t!(
                            "dialog-playlist-already-added-synced",
                            name = name,
                            count = count
                        ),
                        (true, false) => {
                            t!("dialog-playlist-already-added", name = name, count = count)
                        }
                        (false, true) => t!(
                            "dialog-playlist-item-synced-label",
                            name = name,
                            count = count
                        ),
                        (false, false) => {
                            t!("dialog-playlist-item-label", name = name, count = count)
                        }
                    }
                    .to_string();
                    self.add_playlist_cache.push((pl.id.clone(), exists, label));
                }
            }
        }
        let danger = ui.theme().danger;
        let mut add_pl_id: Option<String> = None;
        let mut create_and_add = false;
        let mut close_add_dialog = false;
        let mut new_playlist_resp: Option<Response> = None;

        ui.dialog("add_to_playlist")
            .title(t!("dialog-playlist-title"))
            .children(|ui| {
                if let Some(ref track) = self.state.add_to_playlist_target {
                    ui.column().w_fill().gap(12).py(4).children(|ui| {
                        ui.text(t!(
                            "dialog-playlist-track-label",
                            title = track.display_title(clean)
                        ))
                        .text_sm()
                        .muted()
                        .truncate()
                        .w_fill();

                        if self.add_playlist_cache.is_empty() {
                            ui.text(t!("dialog-playlist-empty")).text_sm().muted();
                        } else {
                            ui.scroll().w_fill().max_h(240).gap(6).children(|ui| {
                                for (pl_id, exists, label) in self.add_playlist_cache.iter() {
                                    let exists = *exists;
                                    ui.key(("add_pl", pl_id), |ui| {
                                        let mut btn = ui.button(label.as_str()).outline().w_fill();
                                        if exists {
                                            btn = btn.icon(IconName::Check).disabled(true);
                                        }
                                        if btn.clicked() && !exists {
                                            add_pl_id = Some(pl_id.clone());
                                        }
                                    });
                                }
                            });
                        }

                        ui.separator();
                        ui.row().w_fill().gap(8).children(|ui| {
                            let input_resp = ui
                                .text_input(&mut self.dialog_new_playlist)
                                .aria_label(t!("dialog-playlist-new-placeholder"))
                                .placeholder(t!("dialog-playlist-new-placeholder"))
                                .autofocus()
                                .w_fill()
                                .response();
                            let create_clicked = ui
                                .button(t!("dialog-playlist-create-add"))
                                .primary()
                                .small()
                                .clicked();
                            if input_resp.submitted() || create_clicked {
                                create_and_add = true;
                            }
                            new_playlist_resp = Some(input_resp);
                        });
                        if !self.dialog_add_playlist_err.is_empty() {
                            ui.text(&self.dialog_add_playlist_err)
                                .text_sm()
                                .text_color(danger);
                        }
                        ui.row().w_fill().justify_end().children(|ui| {
                            if ui.button(t!("common-close")).ghost().small().clicked() {
                                close_add_dialog = true;
                            }
                        });
                    });
                }
            });

        if close_add_dialog || ui.dialog_dismissed("add_to_playlist") {
            self.state.add_to_playlist_target = None;
            self.dialog_new_playlist.clear();
            self.dialog_add_playlist_err.clear();
            if close_add_dialog {
                ui.close_dialog("add_to_playlist");
            }
        } else if let Some(pl_id) = add_pl_id
            && let Some(track) = self.state.add_to_playlist_target.take()
        {
            self.state.add_track_to_playlist(&pl_id, track);
            self.dialog_new_playlist.clear();
            self.dialog_add_playlist_err.clear();
            ui.close_dialog("add_to_playlist");
        } else if create_and_add && let Some(track) = self.state.add_to_playlist_target.clone() {
            let name = self.dialog_new_playlist.clone();
            if self.state.create_playlist_with_track(name, track) {
                self.dialog_new_playlist.clear();
                self.dialog_add_playlist_err.clear();
                self.state.add_to_playlist_target = None;
                ui.close_dialog("add_to_playlist");
            } else {
                self.dialog_add_playlist_err = t!("dialog-create-playlist-empty-err").to_string();
                if let Some(resp) = new_playlist_resp {
                    ui.focus(&resp);
                }
            }
        }
    }

    fn render_period_picker_dialog(&mut self, ui: &mut Ui<'_>) {
        if !sync_and_check_dismiss(ui, "period_picker", &mut self.period_picker_open) {
            self.period_picker_err.clear();
            return;
        }
        let cache_key = {
            let (periods, _) = self.state.active_discover_periods();
            let first = periods
                .first()
                .map(|p| p.list_id ^ ((p.period as u64) << 32))
                .unwrap_or(0);
            let last = periods.last().map(|p| p.list_id).unwrap_or(0);
            (
                self.state.discover_source,
                periods.len(),
                first,
                last,
                self.applied_lang_code,
            )
        };
        if self.period_picker_cache_key != Some(cache_key) {
            self.period_picker_years.clear();
            self.period_picker_chips.clear();
            let (periods, _) = self.state.active_discover_periods();
            self.period_picker_chips.reserve(periods.len());
            for (idx, p) in periods.iter().enumerate() {
                let y = p.display_year();
                if y > 0 && !self.period_picker_years.contains(&y) {
                    self.period_picker_years.push(y);
                }
                let mut label = t!("discover-period-badge", period = p.period as i64).to_string();
                if let Some(md) = p.format_month_day() {
                    label.push_str(" · ");
                    label.push_str(&md);
                }
                self.period_picker_chips.push((idx, y, p.list_id, label));
            }
            self.period_picker_years.sort_unstable_by(|a, b| b.cmp(a));
            self.period_picker_cache_key = Some(cache_key);
        }

        let danger = ui.theme().danger;
        let mut picked_period_idx: Option<usize> = None;
        let mut jump_submitted = false;
        let selected_year = self.period_picker_year;
        let mut next_year: Option<Option<u16>> = None;
        let active_period_idx = self.state.active_discover_periods().1;
        let years = &self.period_picker_years;
        let chips = &self.period_picker_chips;

        ui.dialog("period_picker")
            .title(t!("dialog-period-title"))
            .children(|ui| {
                ui.column().w_fill().gap(12).py(4).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        let submitted = ui
                            .text_input(&mut self.period_picker_jump)
                            .aria_label(t!("dialog-period-title"))
                            .placeholder(t!("dialog-period-jump-placeholder"))
                            .autofocus()
                            .clearable()
                            .w_fill()
                            .submitted();
                        let jump_clicked = ui
                            .button(t!("dialog-period-jump-btn"))
                            .primary()
                            .small()
                            .clicked();
                        if submitted || jump_clicked {
                            jump_submitted = true;
                        }
                    });
                    if !self.period_picker_err.is_empty() {
                        ui.text(&self.period_picker_err)
                            .text_sm()
                            .text_color(danger);
                    }

                    if !years.is_empty() {
                        ui.flow().w_fill().gap(6).children(|ui| {
                            if ui
                                .button(t!("dialog-period-all-years"))
                                .variant(if selected_year.is_none() {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Outline
                                })
                                .small()
                                .clicked()
                            {
                                next_year = Some(None);
                            }
                            for y in years {
                                ui.key(("period_year", *y), |ui| {
                                    if ui
                                        .button(*y)
                                        .variant(if selected_year == Some(*y) {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Outline
                                        })
                                        .small()
                                        .clicked()
                                    {
                                        next_year = Some(Some(*y));
                                    }
                                });
                            }
                        });
                    }
                    let selected_year = next_year.unwrap_or(selected_year);

                    ui.separator();

                    ui.scroll().w_fill().h(320).children(|ui| {
                        ui.flow().w_fill().gap(6).children(|ui| {
                            for (idx, chip_year, list_id, label) in chips {
                                if let Some(fy) = selected_year
                                    && *chip_year != fy
                                {
                                    continue;
                                }
                                ui.key(("period_chip", *list_id), |ui| {
                                    if ui
                                        .button(label.as_str())
                                        .variant(if *idx == active_period_idx {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Outline
                                        })
                                        .small()
                                        .clicked()
                                    {
                                        picked_period_idx = Some(*idx);
                                    }
                                });
                            }
                        });
                    });
                });
            });

        if let Some(y) = next_year {
            self.period_picker_year = y;
        }

        if jump_submitted {
            let num_str: String = self
                .period_picker_jump
                .chars()
                .filter(|c| c.is_ascii_digit())
                .collect();
            let found = num_str.parse::<u32>().ok().and_then(|target_num| {
                self.state
                    .active_discover_periods()
                    .0
                    .iter()
                    .position(|p| p.period == target_num)
            });
            if let Some(pos) = found {
                picked_period_idx = Some(pos);
            } else {
                self.period_picker_err = t!("dialog-period-not-found").to_string();
            }
        }
        if let Some(idx) = picked_period_idx {
            self.state.select_discover_period_index(idx);
            self.period_picker_open = false;
            self.period_picker_err.clear();
            ui.close_dialog("period_picker");
        }
        if ui.dialog_dismissed("period_picker") {
            self.period_picker_open = false;
            self.period_picker_err.clear();
        }
    }

    fn render_lyric_match_dialog(&mut self, ui: &mut Ui<'_>) {
        if !sync_and_check_dismiss(ui, "lyric_match", &mut self.state.lyric_manual_open) {
            return;
        }
        let theme = ui.theme();
        let hover_bg = hover_bg(&theme);
        let lyric_searching = self.state.lyric_searching;
        let mut run_lyric_search = false;
        let mut apply_cand_idx: Option<usize> = None;
        let mut dismiss_lyrics = false;
        let mut close_lyric_dialog = false;

        ui.dialog("lyric_match")
            .title(t!("now-playing-lyric-manual-btn"))
            .children(|ui| {
                ui.column().w_fill().gap(12).py(4).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        let submitted = ui
                            .text_input(&mut self.state.lyric_query_input)
                            .aria_label(t!("now-playing-lyric-manual-btn"))
                            .placeholder(t!("now-playing-lyric-search-placeholder"))
                            .autofocus()
                            .clearable()
                            .w_fill()
                            .submitted();
                        let search_clicked = ui
                            .button(t!("now-playing-lyric-search-btn"))
                            .primary()
                            .small()
                            .icon(IconName::Search)
                            .loading(lyric_searching)
                            .disabled(lyric_searching)
                            .clicked();
                        if (submitted || search_clicked) && !lyric_searching {
                            run_lyric_search = true;
                        }
                    });

                    ui.separator();

                    if lyric_searching {
                        loading_spinner_py(ui, t!("now-playing-lyric-loading"), 40.0, true);
                    } else if self.state.lyric_candidates.is_empty() {
                        ui.empty(t!("now-playing-lyric-no-candidates"))
                            .icon(IconName::Search);
                    } else {
                        let cands = &self.state.lyric_candidates;
                        let row_h = (60.0 * self.state.ui_scale()).round();
                        ui.list(cands.len())
                            .row_height(row_h)
                            .scrollbar_gutter()
                            .h(340.0)
                            .row_key(|i| (cands[i].source, &cands[i].id))
                            .show(|ui, cidx| {
                                let cand = &cands[cidx];
                                let tag = if cand.has_synced {
                                    t!("now-playing-lyric-synced-tag")
                                } else {
                                    t!("now-playing-lyric-plain-tag")
                                };
                                let show_album = !cand.album.is_empty() && cand.album != cand.title;

                                ui.column().w_fill().pb(6).children(|ui| {
                                    let (_, row_resp) = ui
                                        .row()
                                        .w_fill()
                                        .px(10)
                                        .py(8)
                                        .gap(10)
                                        .rounded_md()
                                        .bg_surface()
                                        .bordered()
                                        .hover(|s| s.bg(hover_bg))
                                        .items_center()
                                        .justify_between()
                                        .children_with_response(|ui| {
                                            ui.column().w_fill().min_w(0).gap(2).children(|ui| {
                                                ui.text(&cand.title)
                                                    .font_medium()
                                                    .text_sm()
                                                    .truncate()
                                                    .w_fill();
                                                ui.row()
                                                    .w_fill()
                                                    .min_w(0)
                                                    .gap(6)
                                                    .text_size(12)
                                                    .muted()
                                                    .children(|ui| {
                                                        if !cand.artist.is_empty() {
                                                            ui.text(&cand.artist).truncate();
                                                        }
                                                        if show_album {
                                                            if !cand.artist.is_empty() {
                                                                ui.text("·");
                                                            }
                                                            ui.text(&cand.album).truncate();
                                                        }
                                                        if cand.duration_secs > 0 {
                                                            if !cand.artist.is_empty() || show_album
                                                            {
                                                                ui.text("·");
                                                            }
                                                            ui.text(DisplayDuration(
                                                                cand.duration_secs,
                                                            ))
                                                            .tabular_nums(true);
                                                        }
                                                    });
                                            });
                                            ui.row().gap(4).items_center().children(|ui| {
                                                ui.badge(cand.source.label());
                                                if cand.has_synced {
                                                    ui.badge(tag).primary();
                                                } else {
                                                    ui.badge(tag);
                                                }
                                            });
                                        });
                                    if row_resp.hovered() {
                                        ui.set_cursor(CursorIcon::Pointer);
                                    }
                                    if row_resp.clicked() {
                                        apply_cand_idx = Some(cidx);
                                    }
                                });
                            });
                    }

                    ui.separator();
                    ui.row()
                        .w_fill()
                        .justify_between()
                        .items_center()
                        .children(|ui| {
                            if ui
                                .button(t!("now-playing-lyric-close-btn"))
                                .ghost()
                                .small()
                                .icon(IconName::Close)
                                .clicked()
                            {
                                dismiss_lyrics = true;
                            }
                            if ui.button(t!("common-cancel")).outline().small().clicked() {
                                close_lyric_dialog = true;
                            }
                        });
                });
            });

        if run_lyric_search {
            if self.state.lyric_query_input.trim().is_empty() {
                self.state
                    .set_toast(t!("now-playing-lyric-empty-err").to_string());
            } else {
                self.state.search_lyrics_manual();
            }
        }
        if let Some(cidx) = apply_cand_idx {
            self.state.apply_lyric_candidate(cidx);
            self.state.lyric_manual_open = false;
            ui.close_dialog("lyric_match");
        } else if dismiss_lyrics {
            self.state.dismiss_current_lyrics();
            ui.close_dialog("lyric_match");
        } else if close_lyric_dialog {
            self.state.lyric_manual_open = false;
            ui.close_dialog("lyric_match");
        }

        if ui.dialog_dismissed("lyric_match") {
            self.state.lyric_manual_open = false;
        }
    }

    fn render_export_bili_dialog(&mut self, ui: &mut Ui<'_>) {
        let mut is_open = self.export_bili_playlist.is_some();
        if !sync_and_check_dismiss(ui, "export_bili_fav", &mut is_open) {
            if self.export_bili_playlist.is_some() {
                self.export_bili_playlist = None;
                self.export_bili_err.clear();
            }
            return;
        }

        let signed_in = self.state.user.is_some();
        let track_count = self
            .export_bili_playlist
            .as_ref()
            .and_then(|(pl_id, _)| {
                self.state
                    .persisted
                    .playlists
                    .iter()
                    .find(|p| p.id == *pl_id)
                    .map(|p| p.tracks.len() as i64)
            })
            .unwrap_or(0);
        let mut hasher = DefaultHasher::new();
        self.state.bili_own_fav_folders.len().hash(&mut hasher);
        for f in &self.state.bili_own_fav_folders {
            f.id.hash(&mut hasher);
            f.media_count.hash(&mut hasher);
            f.title.hash(&mut hasher);
        }
        let folder_sig = hasher.finish();
        if self.export_bili_folder_sig != Some(folder_sig) {
            self.export_bili_folder_sig = Some(folder_sig);
            self.export_bili_folder_opts = self
                .state
                .bili_own_fav_folders
                .iter()
                .map(|f| (f.id.to_string(), format!("{} ({})", f.title, f.media_count)))
                .collect();
        }
        let folders_loading = self.state.is_bili_fav_busy();

        if self.export_bili_mode == ExportBiliMode::ExistingFolder
            && !self
                .state
                .bili_own_fav_folders
                .iter()
                .any(|f| f.id == self.export_bili_target_fid)
        {
            if let Some(first) = self.state.bili_own_fav_folders.first() {
                self.export_bili_target_fid = first.id;
                self.export_bili_target_fid_str = first.id.to_string();
            } else {
                self.export_bili_target_fid = 0;
                self.export_bili_target_fid_str = "0".to_string();
            }
        }

        let mut close_dialog = false;
        let mut open_login = false;
        let mut refresh_folders = false;
        let mut submit_export = false;
        let danger = ui.theme().danger;
        let pl_name = self
            .export_bili_playlist
            .as_ref()
            .map(|(_, n)| n.as_str())
            .unwrap_or("");

        ui.dialog("export_bili_fav")
            .title(t!("dialog-export-bili-title"))
            .children(|ui| {
                ui.column().w_fill().gap(12).py(4).children(|ui| {
                    ui.text(t!(
                        "dialog-export-bili-desc",
                        name = pl_name,
                        count = track_count
                    ))
                    .text_sm()
                    .muted()
                    .w_fill();

                    if !signed_in {
                        ui.text(t!("dialog-export-bili-need-login")).text_sm();
                        ui.row().w_fill().justify_end().gap(8).children(|ui| {
                            if ui.button(t!("common-cancel")).ghost().clicked() {
                                close_dialog = true;
                            }
                            if ui
                                .button(t!("dialog-export-bili-login-btn"))
                                .primary()
                                .icon(IconName::LogIn)
                                .clicked()
                            {
                                open_login = true;
                            }
                        });
                        return;
                    }

                    if ui
                        .segmented(&mut self.export_bili_mode)
                        .small()
                        .w_fill()
                        .aria_label(t!("dialog-export-bili-title"))
                        .children(|g| {
                            g.item(ExportBiliMode::NewFolder, t!("dialog-export-bili-mode-new"));
                            g.item(
                                ExportBiliMode::ExistingFolder,
                                t!("dialog-export-bili-mode-existing"),
                            );
                        })
                    {
                        self.export_bili_err.clear();
                    }

                    match self.export_bili_mode {
                        ExportBiliMode::NewFolder => {
                            let err_opt = (!self.export_bili_err.is_empty())
                                .then_some(self.export_bili_err.as_str());
                            let submitted = ui
                                .field(t!("dialog-export-bili-folder-name"))
                                .required()
                                .when_some(err_opt, |f, e| f.error(e))
                                .children(|ui| {
                                    ui.text_input(&mut self.export_bili_new_name)
                                        .placeholder(t!("dialog-export-bili-folder-placeholder"))
                                        .autofocus()
                                        .clearable()
                                        .w_fill()
                                        .response()
                                })
                                .submitted();
                            if submitted && !self.state.fav_syncing {
                                submit_export = true;
                            }
                            ui.checkbox(
                                &mut self.export_bili_private,
                                t!("dialog-export-bili-private"),
                            );
                        }
                        ExportBiliMode::ExistingFolder => {
                            if self.export_bili_folder_opts.is_empty() {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(8)
                                    .children(|ui| {
                                        let label = if folders_loading {
                                            t!("dialog-export-bili-loading-folders")
                                        } else {
                                            t!("dialog-export-bili-no-folders")
                                        };
                                        ui.text(label).text_sm().muted();
                                        if ui
                                            .button(t!("dialog-export-bili-refresh-btn"))
                                            .outline()
                                            .small()
                                            .icon(IconName::Refresh)
                                            .loading(folders_loading)
                                            .disabled(folders_loading)
                                            .clicked()
                                            && !folders_loading
                                        {
                                            refresh_folders = true;
                                        }
                                    });
                            } else {
                                ui.field(t!("dialog-export-bili-select-folder"))
                                    .required()
                                    .children(|ui| {
                                        if ui
                                            .combobox(
                                                &mut self.export_bili_target_fid_str,
                                                &self.export_bili_folder_opts,
                                            )
                                            .aria_label(t!("dialog-export-bili-select-folder"))
                                            .w_fill()
                                            .changed()
                                            && let Ok(parsed) =
                                                self.export_bili_target_fid_str.parse::<u64>()
                                        {
                                            self.export_bili_target_fid = parsed;
                                        }
                                    });
                            }
                            if !self.export_bili_err.is_empty() {
                                ui.text(&self.export_bili_err).text_sm().text_color(danger);
                            }
                        }
                    }

                    ui.checkbox(
                        &mut self.export_bili_link_after,
                        t!("dialog-export-bili-link-after"),
                    );

                    let submit_disabled = self.state.fav_syncing
                        || match self.export_bili_mode {
                            ExportBiliMode::NewFolder => {
                                self.export_bili_new_name.trim().is_empty()
                            }
                            ExportBiliMode::ExistingFolder => {
                                self.export_bili_folder_opts.is_empty()
                            }
                        };
                    ui.row().w_fill().justify_end().gap(8).children(|ui| {
                        if ui.button(t!("common-cancel")).ghost().clicked() {
                            close_dialog = true;
                        }
                        if ui
                            .button(t!("dialog-export-bili-submit"))
                            .primary()
                            .icon(IconName::Upload)
                            .loading(self.state.fav_syncing)
                            .disabled(submit_disabled)
                            .clicked()
                            && !submit_disabled
                        {
                            submit_export = true;
                        }
                    });
                });
            });

        if refresh_folders {
            self.state.load_bili_fav_folders();
        }
        if open_login {
            self.export_bili_resume = self.export_bili_playlist.take();
            self.export_bili_err.clear();
            ui.close_dialog("export_bili_fav");
            self.state.start_qr_login();
        } else if submit_export {
            let link_after = self.export_bili_link_after;
            let pl_id = self
                .export_bili_playlist
                .as_ref()
                .map(|(id, _)| id.clone())
                .unwrap_or_default();
            match self.export_bili_mode {
                ExportBiliMode::NewFolder => {
                    let title = self.export_bili_new_name.trim().to_string();
                    if title.is_empty() {
                        self.export_bili_err =
                            t!("dialog-export-bili-folder-empty-err").to_string();
                    } else {
                        self.state.export_playlist_to_bili(
                            &pl_id,
                            ExportBiliTarget::NewFolder {
                                title,
                                private: self.export_bili_private,
                            },
                            link_after,
                        );
                        self.export_bili_playlist = None;
                        self.export_bili_resume = None;
                        self.export_bili_err.clear();
                        ui.close_dialog("export_bili_fav");
                    }
                }
                ExportBiliMode::ExistingFolder => {
                    let fid = self.export_bili_target_fid;
                    if let Some(folder) =
                        self.state.bili_own_fav_folders.iter().find(|f| f.id == fid)
                    {
                        let folder_title = folder.title.clone();
                        self.state.export_playlist_to_bili(
                            &pl_id,
                            ExportBiliTarget::ExistingFolder {
                                folder_id: fid,
                                folder_title,
                            },
                            link_after,
                        );
                        self.export_bili_playlist = None;
                        self.export_bili_resume = None;
                        self.export_bili_err.clear();
                        ui.close_dialog("export_bili_fav");
                    } else {
                        self.export_bili_err = t!("dialog-export-bili-select-err").to_string();
                    }
                }
            }
        } else if close_dialog || ui.dialog_dismissed("export_bili_fav") {
            self.export_bili_playlist = None;
            self.export_bili_resume = None;
            self.export_bili_err.clear();
            ui.close_dialog("export_bili_fav");
        }
    }
}
