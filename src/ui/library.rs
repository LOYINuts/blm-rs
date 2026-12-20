//! Library pages: Local Playlists (with pinned Liked Songs), Bilibili Favorites, History, and
//! Play Queue.
//!
//! All lists borrow `&[Track]` directly from `AppState` and render through virtualized `ui.list`
//! with `scrollbar_gutter`, native `alert_dialog` delete guard, and zero per-frame `Vec` cloning.

use std::fmt::Write as _;

use cpui::{ButtonVariant, CursorIcon, FileDialog, IconName, Ui, t};

use crate::i18n::repeat_mode_msg;
use crate::state::{ExportBiliTarget, PlaylistSelection};
use crate::ui::theme::{hover_bg, repeat_mode_icon};
use crate::ui::widgets::{
    StackBuf, TrackListAction, loading_spinner, page_header, render_track_list,
};
use crate::ui::{BlmApp, ExportBiliMode, TrackListContext};

impl BlmApp {
    pub(super) fn render_playlists_page(&mut self, ui: &mut Ui<'_>) {
        let pl_len = self.state.persisted.playlists.len();
        let fav_len = self.state.persisted.favorites.len();
        let clean = self.state.persisted.settings.clean_titles;
        let theme = ui.theme();
        let accent = theme.accent;
        let muted_fg = theme.muted_foreground;
        let active_bg = theme.surface.mix(accent, 0.16);
        let hover_bg = hover_bg(&theme);
        let importing = self.state.fav_importing;

        let selection_valid = match &self.state.playlist_selection {
            PlaylistSelection::Favorites => true,
            PlaylistSelection::Playlist(id) => {
                self.state.persisted.playlists.iter().any(|p| p.id == *id)
            }
        };
        if !selection_valid {
            self.state.playlist_selection = self
                .state
                .persisted
                .playlists
                .first()
                .map(|p| PlaylistSelection::Playlist(p.id.clone()))
                .unwrap_or(PlaylistSelection::Favorites);
        }
        let show_favorites = matches!(&self.state.playlist_selection, PlaylistSelection::Favorites);
        let active_idx = match &self.state.playlist_selection {
            PlaylistSelection::Playlist(id) => self
                .state
                .persisted
                .playlists
                .iter()
                .position(|p| p.id == *id)
                .unwrap_or(0),
            PlaylistSelection::Favorites => 0,
        };

        let mut open_create = false;
        let mut open_import_fav = false;
        let mut open_export_bili: Option<(String, String)> = None;
        let mut pull_bili_pl_id: Option<String> = None;
        let mut push_bili_pl_id: Option<(String, u64)> = None;
        let mut unlink_bili_pl_id: Option<(String, String)> = None;
        let mut select_favorites = false;
        let mut select_pl_id: Option<String> = None;
        let mut play_favorites = false;
        let mut play_selected = false;
        let mut rename_target: Option<(String, String)> = None;
        let mut request_delete: Option<(String, String)> = None;
        let mut fav_list_action: Option<TrackListAction> = None;
        let mut pl_list_action: Option<(String, TrackListAction)> = None;

        ui.column().fill().gap(14).children(|ui| {
            page_header(
                ui,
                t!("playlists-title"),
                Some(t!("playlists-subtitle")),
                |ui| {
                    ui.flow().gap(8).children(|ui| {
                        if ui
                            .button(t!("playlists-new-btn"))
                            .primary()
                            .small()
                            .icon(IconName::FolderPlus)
                            .clicked()
                        {
                            open_create = true;
                        }
                        if ui
                            .button(t!("playlists-bili-import-btn"))
                            .outline()
                            .small()
                            .icon(IconName::Download)
                            .loading(importing)
                            .disabled(importing)
                            .clicked()
                        {
                            open_import_fav = true;
                        }
                        if ui
                            .button(t!("playlists-import-json"))
                            .ghost()
                            .small()
                            .icon(IconName::Upload)
                            .clicked()
                        {
                            ui.show_file_dialog(
                                "import_playlists",
                                FileDialog::open_file()
                                    .title(t!("playlists-import-dialog-title").to_string())
                                    .filter(t!("file-filter-json").to_string(), &["json"]),
                            );
                        }
                        if pl_len > 0
                            && ui
                                .button(t!("playlists-export-json"))
                                .ghost()
                                .small()
                                .icon(IconName::FileJson)
                                .clicked()
                        {
                            ui.show_file_dialog(
                                "export_playlists",
                                FileDialog::save_file()
                                    .title(t!("playlists-export-dialog-title").to_string())
                                    .file_name("blm-playlists.json")
                                    .filter(t!("file-filter-json").to_string(), &["json"]),
                            );
                        }
                    });
                },
            );

            let playlists = &self.state.persisted.playlists;
            let bili_folders = &self.state.bili_own_fav_folders;
            let syncing = self.state.fav_syncing;

            let narrow_split = ui.available_width() < 560.0;
            let left_w = if narrow_split { 140.0 } else { 220.0 };
            ui.row().fill().gap(12).items_start().children(|ui| {
                // Left playlist selector card: Liked Songs is pinned at the top while
                // user-created playlists scroll independently.
                ui.card().w(left_w).h_fill().p(10).children(|ui| {
                    ui.column().fill().gap(6).children(|ui| {
                        ui.key("pl_sel_favorites", |ui| {
                            let active = show_favorites;
                            let (_, resp) = ui
                                .row()
                                .w_fill()
                                .px(10)
                                .py(8)
                                .gap(8)
                                .items_center()
                                .rounded_md()
                                .when(active, |c| c.bg(active_bg))
                                .when(!active, |c| c.hover(|s| s.bg(hover_bg)))
                                .children_with_response(|ui| {
                                    ui.icon(IconName::Heart).size(15).text_color(if active {
                                        accent
                                    } else {
                                        muted_fg
                                    });
                                    ui.text(t!("nav-favorites"))
                                        .text_sm()
                                        .truncate()
                                        .w_fill()
                                        .when(active, |txt| txt.font_semibold().text_color(accent));
                                    ui.text(fav_len).text_size(11).tabular_nums(true).muted();
                                });
                            if resp.hovered() {
                                ui.set_cursor(CursorIcon::Pointer);
                            }
                            if resp.clicked() {
                                select_favorites = true;
                            }
                        });
                        ui.separator();
                        if playlists.is_empty() {
                            ui.column().w_fill().px(10).py(8).children(|ui| {
                                ui.text(t!("playlists-empty-title")).text_sm().muted();
                            });
                        } else {
                            ui.scroll().fill().gap(6).children(|ui| {
                                for (idx, pl) in playlists.iter().enumerate() {
                                    let active = !show_favorites && idx == active_idx;
                                    ui.key(("pl_sel", &pl.id), |ui| {
                                        let (_, resp) = ui
                                            .row()
                                            .w_fill()
                                            .px(10)
                                            .py(8)
                                            .gap(8)
                                            .items_center()
                                            .rounded_md()
                                            .when(active, |c| c.bg(active_bg))
                                            .when(!active, |c| c.hover(|s| s.bg(hover_bg)))
                                            .children_with_response(|ui| {
                                                ui.icon(IconName::Folder).size(15).text_color(
                                                    if active { accent } else { muted_fg },
                                                );
                                                ui.text(&pl.name)
                                                    .text_sm()
                                                    .truncate()
                                                    .w_fill()
                                                    .when(active, |txt| {
                                                        txt.font_semibold().text_color(accent)
                                                    });
                                                if pl.linked_fav_id.is_some() {
                                                    ui.icon(IconName::Link)
                                                        .size(12)
                                                        .text_color(accent);
                                                }
                                                ui.text(pl.tracks.len())
                                                    .text_size(11)
                                                    .tabular_nums(true)
                                                    .muted();
                                            });
                                        if resp.hovered() {
                                            ui.set_cursor(CursorIcon::Pointer);
                                        }
                                        if resp.clicked() {
                                            select_pl_id = Some(pl.id.clone());
                                        }
                                    });
                                }
                            });
                        }
                    });
                });

                // Right detail hero + virtualized track list
                ui.column().fill().min_w(0).gap(12).children(|ui| {
                    if show_favorites {
                        ui.card().children(|ui| {
                            ui.column().w_fill().gap(10).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .gap(12)
                                    .items_center()
                                    .justify_between()
                                    .children(|ui| {
                                        ui.column().w_fill().min_w(0).gap(3).children(|ui| {
                                            ui.heading(t!("nav-favorites")).truncate().w_fill();
                                            ui.flow().w_fill().gap(8).children(|ui| {
                                                ui.text(t!(
                                                    "playlists-track-count",
                                                    count = fav_len as i64
                                                ))
                                                .text_sm()
                                                .muted();
                                                ui.badge(t!("playlists-system-badge")).primary();
                                            });
                                        });
                                        if fav_len > 0
                                            && ui
                                                .button(t!("common-play-all"))
                                                .primary()
                                                .small()
                                                .icon(IconName::Play)
                                                .clicked()
                                        {
                                            play_favorites = true;
                                        }
                                    });
                                ui.text(t!("favorites-subtitle")).text_sm().muted();
                            });
                        });

                        if fav_len == 0 {
                            ui.card().fill().children(|ui| {
                                ui.empty(t!("favorites-empty-title"))
                                    .icon(IconName::Heart)
                                    .description(t!("favorites-empty"));
                            });
                        } else {
                            fav_list_action = render_track_list(
                                &self.state,
                                ui,
                                &self.state.persisted.favorites,
                                clean,
                                &TrackListContext::General,
                                None,
                            );
                        }
                    } else {
                        let pl = &playlists[active_idx];
                        ui.card().children(|ui| {
                            ui.column().w_fill().gap(10).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .gap(12)
                                    .items_center()
                                    .justify_between()
                                    .children(|ui| {
                                        ui.column().w_fill().min_w(0).gap(3).children(|ui| {
                                            ui.heading(&pl.name).truncate().w_fill();
                                            ui.flow().w_fill().gap(8).children(|ui| {
                                                ui.text(t!(
                                                    "playlists-track-count",
                                                    count = pl.tracks.len() as i64
                                                ))
                                                .text_sm()
                                                .muted();
                                                if let Some(fid) = pl.linked_fav_id {
                                                    let mut fid_buf = StackBuf::<24>::new();
                                                    let _ = write!(fid_buf, "{fid}");
                                                    let folder_name = bili_folders
                                                        .iter()
                                                        .find(|f| f.id == fid)
                                                        .map(|f| f.title.as_str())
                                                        .unwrap_or(fid_buf.as_str());
                                                    ui.badge(t!(
                                                        "playlists-bili-linked-badge",
                                                        folder = folder_name
                                                    ))
                                                    .primary();
                                                }
                                            });
                                        });
                                        if !pl.tracks.is_empty()
                                            && ui
                                                .button(t!("playlists-play-btn"))
                                                .primary()
                                                .small()
                                                .icon(IconName::Play)
                                                .clicked()
                                        {
                                            play_selected = true;
                                        }
                                    });
                                ui.flow().w_fill().gap(8).children(|ui| {
                                    let pl_syncing = self.state.fav_syncing_playlist.as_deref()
                                        == Some(pl.id.as_str());
                                    if let Some(fid) = pl.linked_fav_id {
                                        if ui
                                            .button(t!("playlists-bili-pull-btn"))
                                            .outline()
                                            .small()
                                            .icon(IconName::Refresh)
                                            .loading(pl_syncing)
                                            .disabled(syncing)
                                            .clicked()
                                        {
                                            pull_bili_pl_id = Some(pl.id.clone());
                                        }
                                        if !pl.tracks.is_empty()
                                            && ui
                                                .button(t!("playlists-bili-push-btn"))
                                                .outline()
                                                .small()
                                                .icon(IconName::Upload)
                                                .loading(pl_syncing)
                                                .disabled(syncing)
                                                .clicked()
                                        {
                                            push_bili_pl_id = Some((pl.id.clone(), fid));
                                        }
                                        if ui
                                            .button(t!("playlists-bili-unlink-btn"))
                                            .ghost()
                                            .small()
                                            .icon(IconName::Close)
                                            .disabled(syncing)
                                            .clicked()
                                        {
                                            unlink_bili_pl_id =
                                                Some((pl.id.clone(), pl.name.clone()));
                                        }
                                    } else if ui
                                        .button(t!("playlists-bili-export-btn"))
                                        .outline()
                                        .small()
                                        .icon(IconName::Upload)
                                        .loading(pl_syncing)
                                        .disabled(syncing)
                                        .clicked()
                                    {
                                        open_export_bili = Some((pl.id.clone(), pl.name.clone()));
                                    }
                                    if ui
                                        .button(t!("playlists-rename-btn"))
                                        .outline()
                                        .small()
                                        .icon(IconName::Edit)
                                        .disabled(syncing)
                                        .clicked()
                                    {
                                        rename_target = Some((pl.id.clone(), pl.name.clone()));
                                    }
                                    if ui
                                        .button(t!("playlists-delete-btn"))
                                        .ghost()
                                        .small()
                                        .icon(IconName::Trash)
                                        .disabled(syncing)
                                        .clicked()
                                    {
                                        request_delete = Some((pl.id.clone(), pl.name.clone()));
                                    }
                                });
                            });
                        });

                        if pl.tracks.is_empty() {
                            ui.card().fill().children(|ui| {
                                ui.empty(t!("playlists-selected-empty-title"))
                                    .icon(IconName::MusicNote)
                                    .description(t!("playlists-selected-empty"));
                            });
                        } else {
                            let ctx = TrackListContext::Playlist(&pl.id);
                            if let Some(act) =
                                render_track_list(&self.state, ui, &pl.tracks, clean, &ctx, None)
                            {
                                pl_list_action = Some((pl.id.clone(), act));
                            }
                        }
                    }
                });
            });
        });

        if open_create {
            self.state.new_playlist_name.clear();
            self.create_playlist_err.clear();
            self.create_playlist_open = true;
        }
        if open_import_fav {
            self.import_fav_err.clear();
            self.import_fav_open = true;
        }
        if select_favorites {
            self.state.playlist_selection = PlaylistSelection::Favorites;
        } else if let Some(id) = select_pl_id {
            self.state.playlist_selection = PlaylistSelection::Playlist(id);
        }
        if play_favorites {
            let favs = self.state.persisted.favorites.as_ref().clone();
            self.state.play_queue(favs, 0);
        }
        if play_selected {
            let tracks = match &self.state.playlist_selection {
                PlaylistSelection::Playlist(id) => self
                    .state
                    .persisted
                    .playlists
                    .iter()
                    .find(|p| p.id == *id)
                    .or_else(|| self.state.persisted.playlists.first())
                    .map(|p| p.tracks.clone()),
                PlaylistSelection::Favorites => None,
            };
            if let Some(tracks) = tracks {
                self.state.play_queue(tracks, 0);
            }
        }
        if let Some(target) = rename_target {
            self.rename_playlist_err.clear();
            self.rename_playlist_id = Some(target.0);
            self.rename_playlist_draft = target.1;
        }
        if let Some(target) = request_delete {
            self.delete_playlist_target = Some(target);
            ui.open_dialog("delete_playlist");
        }
        if let Some((pl_id, pl_name)) = open_export_bili {
            self.export_bili_resume = None;
            self.export_bili_err.clear();
            self.export_bili_new_name = pl_name.clone();
            self.export_bili_private = false;
            self.export_bili_link_after = true;
            self.export_bili_target_fid = self
                .state
                .bili_own_fav_folders
                .first()
                .map(|f| f.id)
                .unwrap_or(0);
            self.export_bili_target_fid_str = self.export_bili_target_fid.to_string();
            self.export_bili_mode = ExportBiliMode::NewFolder;
            self.export_bili_playlist = Some((pl_id, pl_name));
            if self.state.user.is_some() && self.state.bili_own_fav_folders.is_empty() {
                self.state.load_bili_fav_folders();
            }
        }
        if let Some(pl_id) = pull_bili_pl_id {
            self.state.sync_linked_playlist_from_bili(&pl_id);
        }
        if let Some((pl_id, folder_id)) = push_bili_pl_id {
            let folder_title = self
                .state
                .bili_own_fav_folders
                .iter()
                .find(|f| f.id == folder_id)
                .map(|f| f.title.clone())
                .unwrap_or_else(|| folder_id.to_string());
            self.state.export_playlist_to_bili(
                &pl_id,
                ExportBiliTarget::ExistingFolder {
                    folder_id,
                    folder_title,
                },
                false,
            );
        }
        if let Some(target) = unlink_bili_pl_id {
            self.unlink_playlist_target = Some(target);
            ui.open_dialog("unlink_bili_playlist");
        }
        if let Some(act) = fav_list_action {
            self.apply_track_list_action(ui, act, &TrackListContext::General, |st| {
                &st.persisted.favorites
            });
        }
        if let Some((pl_id, act)) = pl_list_action {
            let ctx = TrackListContext::Playlist(&pl_id);
            self.apply_track_list_action(ui, act, &ctx, |st| {
                st.persisted
                    .playlists
                    .iter()
                    .find(|p| p.id == pl_id)
                    .map(|p| p.tracks.as_slice())
                    .unwrap_or(&[])
            });
        }
    }

    pub(super) fn render_bili_favs_page(&mut self, ui: &mut Ui<'_>) {
        let is_signed_in = self.state.user.is_some();
        let viewing_own = self.state.is_viewing_own_fav_folders();
        let folders_empty = self.state.bili_fav_folders.is_empty();
        let tracks_len = self.state.bili_fav_tracks.len();
        let selected_fid = self.state.selected_fav_folder_id;
        let folders_loading = self.state.bili_fav_folders_loading;
        let tracks_loading = self.state.bili_fav_tracks_loading;
        let loading = folders_loading || tracks_loading;
        let importing = self.state.fav_importing;
        let has_more = self.state.bili_fav_has_more;
        let page = self.state.bili_fav_page;
        let clean = self.state.persisted.settings.clean_titles;

        let mut open_import_fav = false;
        let mut start_login = false;
        let mut refresh_favs = false;
        let mut back_to_own_favs = false;
        let mut select_folder: Option<u64> = None;
        let mut play_folder = false;
        let mut save_local: Option<u64> = None;
        let mut load_more: Option<(u64, u32)> = None;
        let mut list_action: Option<TrackListAction> = None;

        ui.column().fill().gap(14).children(|ui| {
            page_header(
                ui,
                t!("bili-favs-title"),
                Some(t!("bili-favs-subtitle")),
                |ui| {
                    ui.row().gap(8).children(|ui| {
                        if !viewing_own
                            && is_signed_in
                            && ui
                                .button(t!("bili-favs-my-folders"))
                                .outline()
                                .small()
                                .icon(IconName::Folder)
                                .clicked()
                        {
                            back_to_own_favs = true;
                        }
                        if !(folders_empty && tracks_len == 0) {
                            if ui
                                .button(t!("playlists-bili-import-btn"))
                                .primary()
                                .small()
                                .icon(IconName::Download)
                                .loading(importing)
                                .clicked()
                            {
                                open_import_fav = true;
                            }
                            if !is_signed_in
                                && ui
                                    .button(t!("bili-favs-signin-private"))
                                    .outline()
                                    .small()
                                    .icon(IconName::LogIn)
                                    .clicked()
                            {
                                start_login = true;
                            }
                        }
                        if (self.state.can_refresh_bili_favs() || !folders_empty || tracks_len > 0)
                            && ui
                                .button(t!("bili-favs-refresh"))
                                .outline()
                                .small()
                                .icon(IconName::Refresh)
                                .loading(loading)
                                .disabled(loading)
                                .clicked()
                        {
                            refresh_favs = true;
                        }
                    });
                },
            );

            if folders_empty && tracks_len == 0 {
                if folders_loading {
                    let label = if viewing_own {
                        t!("bili-favs-loading-own-folders")
                    } else {
                        t!("bili-favs-loading-folders")
                    };
                    loading_spinner(ui, label);
                } else {
                    ui.card().fill().children(|ui| {
                        ui.empty(t!("bili-favs-empty-title"))
                            .icon(IconName::Star)
                            .description(t!("bili-favs-empty-hint"))
                            .children(|ui| {
                                ui.row().gap(10).children(|ui| {
                                    if ui
                                        .button(t!("playlists-bili-import-btn"))
                                        .primary()
                                        .icon(IconName::Download)
                                        .loading(importing)
                                        .disabled(importing)
                                        .clicked()
                                    {
                                        open_import_fav = true;
                                    }
                                    if !is_signed_in
                                        && ui
                                            .button(t!("bili-favs-signin-private"))
                                            .outline()
                                            .icon(IconName::LogIn)
                                            .clicked()
                                    {
                                        start_login = true;
                                    }
                                });
                            });
                    });
                }
                return;
            }

            ui.scroll().w_fill().max_h(112).children(|ui| {
                ui.flow().w_fill().gap(8).children(|ui| {
                    for folder in &self.state.bili_fav_folders {
                        let active = selected_fid == Some(folder.id);
                        ui.key(("bili_fav_folder", folder.id), |ui| {
                            if ui
                                .button(format_args!("{} ({})", folder.title, folder.media_count))
                                .variant(if active {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Outline
                                })
                                .small()
                                .clicked()
                            {
                                select_folder = Some(folder.id);
                            }
                        });
                    }
                });
            });

            if let Some(fid) = selected_fid {
                let is_own_folder =
                    is_signed_in && self.state.bili_own_fav_folders.iter().any(|f| f.id == fid);
                let save_label = if is_own_folder {
                    t!("bili-favs-save-sync")
                } else {
                    t!("bili-favs-save-local")
                };
                ui.flow().w_fill().gap(8).children(|ui| {
                    if tracks_len > 0
                        && ui
                            .button(t!("bili-favs-play-folder"))
                            .primary()
                            .small()
                            .icon(IconName::Play)
                            .clicked()
                    {
                        play_folder = true;
                    }
                    if ui
                        .button(save_label)
                        .outline()
                        .small()
                        .icon(if is_own_folder {
                            IconName::Link
                        } else {
                            IconName::Download
                        })
                        .loading(importing)
                        .disabled(importing)
                        .clicked()
                    {
                        save_local = Some(fid);
                    }
                });
            }

            if loading && tracks_len == 0 {
                loading_spinner(ui, t!("bili-favs-loading-tracks"));
            } else if tracks_len == 0 {
                ui.empty(t!("bili-favs-empty-folder")).icon(IconName::Star);
            } else {
                list_action = render_track_list(
                    &self.state,
                    ui,
                    &self.state.bili_fav_tracks,
                    clean,
                    &TrackListContext::General,
                    None,
                );
                if has_more && let Some(fid) = selected_fid {
                    ui.row().w_fill().center().pt(4).children(|ui| {
                        if ui
                            .button(t!("bili-favs-load-more"))
                            .outline()
                            .loading(loading)
                            .disabled(loading)
                            .clicked()
                        {
                            load_more = Some((fid, page + 1));
                        }
                    });
                }
            }
        });

        if open_import_fav {
            self.import_fav_err.clear();
            self.import_fav_open = true;
        }
        if start_login {
            self.state.start_qr_login();
        }
        if refresh_favs {
            self.state.refresh_bili_favs();
        }
        if back_to_own_favs {
            self.state.load_bili_fav_folders();
        }
        if let Some(fid) = select_folder {
            self.state.load_bili_fav_tracks(fid, 1);
        }
        if play_folder {
            let tracks = self.state.bili_fav_tracks.clone();
            self.state.play_queue(tracks, 0);
        }
        if let Some(fid) = save_local {
            self.state.import_public_fav_folder_by_id(fid);
        }
        if let Some((fid, next_page)) = load_more {
            self.state.load_bili_fav_tracks(fid, next_page);
        }
        if let Some(act) = list_action {
            self.apply_track_list_action(ui, act, &TrackListContext::General, |st| {
                &st.bili_fav_tracks
            });
        }
    }

    pub(super) fn render_history_page(&mut self, ui: &mut Ui<'_>) {
        let hist_len = self.state.persisted.history.len();
        let clean = self.state.persisted.settings.clean_titles;
        let mut play_all = false;
        let mut clear_hist = false;
        let mut list_action: Option<TrackListAction> = None;

        ui.column().fill().gap(14).children(|ui| {
            page_header(
                ui,
                t!("history-title", count = hist_len as i64),
                None,
                |ui| {
                    ui.row().gap(8).children(|ui| {
                        if hist_len > 0
                            && ui
                                .button(t!("common-play-all"))
                                .primary()
                                .icon(IconName::Play)
                                .clicked()
                        {
                            play_all = true;
                        }
                        if hist_len > 0
                            && ui
                                .button(t!("history-clear"))
                                .outline()
                                .icon(IconName::Trash)
                                .clicked()
                        {
                            clear_hist = true;
                        }
                    });
                },
            );

            if hist_len == 0 {
                ui.empty(t!("history-empty-title"))
                    .icon(IconName::History)
                    .description(t!("history-empty"));
            } else {
                list_action = render_track_list(
                    &self.state,
                    ui,
                    &self.state.persisted.history,
                    clean,
                    &TrackListContext::General,
                    None,
                );
            }
        });

        if play_all {
            let hist = self.state.persisted.history.as_ref().clone();
            self.state.play_queue(hist, 0);
        }
        if clear_hist {
            self.clear_history_confirm_open = true;
            ui.open_dialog("clear_history");
        }
        if let Some(act) = list_action {
            self.apply_track_list_action(ui, act, &TrackListContext::General, |st| {
                &st.persisted.history
            });
        }
    }

    pub(super) fn render_queue_page(&mut self, ui: &mut Ui<'_>) {
        let q_len = self.state.queue.len();
        let clean = self.state.persisted.settings.clean_titles;
        let repeat_mode = self.state.persisted.settings.repeat_mode;
        let mut repeat_buf = StackBuf::<64>::new();
        let _ = write!(repeat_buf, "{}", repeat_mode_msg(repeat_mode));
        let repeat_label = repeat_buf.as_str();
        let mut cycle_mode = false;
        let mut clear_queue = false;
        let mut list_action: Option<TrackListAction> = None;

        ui.column().fill().gap(14).children(|ui| {
            page_header(
                ui,
                t!("queue-title", count = q_len as i64),
                Some(t!("queue-mode-subtitle", mode = repeat_label)),
                |ui| {
                    ui.row().gap(8).children(|ui| {
                        if ui
                            .button(t!("queue-switch-mode", mode = repeat_label))
                            .outline()
                            .small()
                            .icon(repeat_mode_icon(repeat_mode))
                            .clicked()
                        {
                            cycle_mode = true;
                        }
                        if q_len > 0
                            && ui
                                .button(t!("queue-clear"))
                                .outline()
                                .small()
                                .icon(IconName::Trash)
                                .clicked()
                        {
                            clear_queue = true;
                        }
                    });
                },
            );

            if q_len == 0 {
                ui.empty(t!("queue-empty-title"))
                    .icon(IconName::List)
                    .description(t!("queue-empty"));
            } else {
                list_action = render_track_list(
                    &self.state,
                    ui,
                    &self.state.queue,
                    clean,
                    &TrackListContext::Queue,
                    None,
                );
            }
        });

        if cycle_mode {
            self.state.cycle_repeat_mode();
        }
        if clear_queue {
            self.clear_queue_confirm_open = true;
            ui.open_dialog("clear_queue");
        }
        if let Some(act) = list_action {
            self.apply_track_list_action(ui, act, &TrackListContext::Queue, |st| &st.queue);
        }
    }
}
