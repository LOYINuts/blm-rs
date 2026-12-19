//! Now Playing & Synchronized Lyrics page — zero-clone rendering with virtualized smooth-scrolling
//! full lyrics (`ui.list` + `ui.scroll_to_row`), `ui.card()`, `ui.segmented()`, and `ui.empty()`.

use std::fmt::Write as _;

use cpui::{Align, ButtonVariant, Color, CursorIcon, IconName, Ui, t};

use crate::i18n::repeat_mode_msg;
use crate::lyrics::{LyricLine, LyricStatus, active_lyric_index};
use crate::state::NavTab;
use crate::ui::theme::{hover_bg, repeat_mode_icon};
use crate::ui::widgets::{
    StackBuf, TrackListAction, loading_spinner_py, render_cover_hd, render_track_list,
};
use crate::ui::{BlmApp, NowPlayingTab, TrackListContext};

struct LyricRowOpts {
    is_cur: bool,
    interactive: bool,
    centered: bool,
    text_size: u32,
    hover_bg: Color,
    accent: Color,
    offset: f64,
}

fn render_lyric_row(ui: &mut Ui<'_>, line: &LyricLine, opts: LyricRowOpts) -> Option<f64> {
    let mut col = ui
        .column()
        .w_fill()
        .px(if opts.centered { 8 } else { 10 })
        .py(if opts.centered && opts.is_cur {
            6
        } else if opts.centered {
            3
        } else {
            4
        })
        .gap(if opts.centered { 3 } else { 2 })
        .rounded_md();
    if opts.centered {
        col = col.items_center();
    }
    if opts.interactive {
        col = col.hover(|s| s.bg(opts.hover_bg));
    }

    let (_, resp) = col.children_with_response(|ui| {
        {
            let mut t = ui.text(&line.text).text_size(opts.text_size).w_fill();
            if opts.is_cur {
                t = t.font_bold().text_color(opts.accent);
            } else if opts.centered {
                t = t.muted();
            }
            if opts.centered {
                t.text_align(Align::Center);
            }
        }

        if let Some(ref tr) = line.translation {
            let tr_size = if opts.centered && opts.is_cur {
                14
            } else if !opts.centered && opts.is_cur {
                13
            } else {
                12
            };
            let mut sub = ui.text(tr).text_size(tr_size).w_fill();
            if opts.is_cur {
                sub = sub.text_color(opts.accent.alpha(0.8));
            } else {
                sub = sub.muted();
            }
            if opts.centered {
                sub.text_align(Align::Center);
            }
        }
    });

    if opts.interactive && resp.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    if opts.interactive && resp.clicked() {
        Some((line.time_secs + opts.offset).max(0.0))
    } else {
        None
    }
}

enum NowPlayingAction {
    ToggleFav,
    Download,
    AddPlaylist,
    OpenParts,
    CopyBv,
    AdjustOffset(f64),
    ResetOffset,
    ToggleFullView,
    CopyLyrics,
    OpenManualMatch,
    DismissLyrics,
    EnableLyrics,
    CycleRepeat,
    Seek(f64),
    QueueRow(TrackListAction),
}

impl BlmApp {
    pub(super) fn render_now_playing_page(&mut self, ui: &mut Ui<'_>) {
        if self.state.current_track.is_none() {
            let queue_empty = self.state.queue.is_empty();
            let clean = self.state.persisted.settings.clean_titles;
            let mut go_discover = false;
            let mut start_queue = false;
            let mut queue_action = None;
            ui.column().fill().gap(14).children(|ui| {
                ui.card().children(|ui| {
                    ui.row()
                        .w_fill()
                        .gap(12)
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .children(|ui| {
                            ui.column().min_w(220).gap(3).children(|ui| {
                                ui.text(t!("now-playing-empty-title")).font_semibold();
                                ui.text(t!("now-playing-empty-desc")).text_sm().muted();
                            });
                            ui.row().gap(8).children(|ui| {
                                if !queue_empty
                                    && ui
                                        .button(t!("common-play-all"))
                                        .primary()
                                        .icon(IconName::Play)
                                        .clicked()
                                {
                                    start_queue = true;
                                }
                                if ui
                                    .button(t!("now-playing-go-discover"))
                                    .outline()
                                    .icon(IconName::Compass)
                                    .clicked()
                                {
                                    go_discover = true;
                                }
                            });
                        });
                });
                if !queue_empty {
                    ui.card().fill().children(|ui| {
                        queue_action = render_track_list(
                            &self.state,
                            ui,
                            &self.state.queue,
                            clean,
                            &TrackListContext::Queue,
                            None,
                        );
                    });
                }
            });
            if start_queue {
                self.state.play_queue_index(0);
            }
            if go_discover {
                self.state.active_tab = NavTab::Discover;
            }
            if let Some(action) = queue_action {
                self.apply_track_list_action(ui, action, &TrackListContext::Queue, |st| &st.queue);
            }
            return;
        }

        let theme = ui.theme();
        let accent = theme.accent;
        let hover_bg = hover_bg(&theme);
        let clean = self.state.persisted.settings.clean_titles;
        let lyric_offset = self.state.current_lyric_offset();
        let lyric_full = self.state.lyric_full_view;
        let play_pos = self.state.audio_snap.position_secs;
        let repeat_mode = self.state.persisted.settings.repeat_mode;
        let lyrics_off =
            !self.state.persisted.settings.lyrics_enabled || self.state.lyric_dismissed;
        let queue_len = self.state.queue.len();
        let lyric_req_id = self.state.lyric_request_id;
        let (_, win_h) = ui.window_size();
        let page_h = (win_h
            - (crate::ui::PLAYER_BAR_BASE_HEIGHT * self.state.ui_scale()).round()
            - crate::ui::NOW_PLAYING_VERTICAL_CHROME)
            .max(360.0);
        let mut active_np_tab = self.now_playing_tab;
        let mut next_scrolled_lyric_key = self.last_scrolled_lyric_key;
        let mut action: Option<NowPlayingAction> = None;

        {
            let state = &self.state;
            let track = state.current_track.as_ref().expect("checked above");
            let is_fav = state.is_favorite(&track.bvid, track.page, track.cid);
            let is_dl = state.is_downloading(&track.bvid, track.page);

            ui.row()
                .w_fill()
                .gap(22)
                .items_stretch()
                .flex_wrap()
                .children(|ui| {
                    // Left: Album Cover & Track Card
                    ui.card()
                        .w(332)
                        .min_w(260)
                        .items_center()
                        .justify_center()
                        .children(|ui| {
                            render_cover_hd(state, ui, &track.cover_url, 288.0, 260.0);

                            ui.column().w_fill().min_w(0).gap(4).children(|ui| {
                                ui.heading(track.display_title(clean)).w_fill();
                                ui.text(&track.artist).text_sm().muted().truncate().w_fill();
                                if let Some(ref part) = track.part_title {
                                    ui.text(t!(
                                        "track-page-part",
                                        page = track.page as i64,
                                        part = part.as_str()
                                    ))
                                    .text_sm()
                                    .text_color(accent)
                                    .truncate()
                                    .w_fill();
                                }
                            });

                            ui.flow().w_fill().gap(6).children(|ui| {
                                ui.badge(&track.bvid);
                                if !state.current_quality_label.is_empty() {
                                    ui.badge(&state.current_quality_label).primary();
                                }
                                if state.loading_track {
                                    ui.badge(t!("now-playing-loading-stream"));
                                }
                            });

                            if let LyricStatus::Loaded(ref doc) = state.lyric_status {
                                let mut source_buf = StackBuf::<64>::new();
                                let _ = write!(source_buf, "{}", doc.source.label());
                                ui.text(t!(
                                    "now-playing-lyric-matched-info",
                                    title = doc.matched_title.as_str(),
                                    artist = doc.matched_artist.as_str(),
                                    source = source_buf.as_str()
                                ))
                                .text_size(11)
                                .muted()
                                .truncate()
                                .w_fill();
                            }

                            ui.separator();

                            // Primary actions row
                            ui.row().w_fill().gap(8).children(|ui| {
                                if ui
                                    .button(if is_fav {
                                        t!("common-liked")
                                    } else {
                                        t!("common-like")
                                    })
                                    .variant(if is_fav {
                                        ButtonVariant::Primary
                                    } else {
                                        ButtonVariant::Outline
                                    })
                                    .small()
                                    .icon(IconName::Heart)
                                    .w_fill()
                                    .clicked()
                                {
                                    action = Some(NowPlayingAction::ToggleFav);
                                }
                                if ui
                                    .button(if is_dl {
                                        t!("common-cancel")
                                    } else {
                                        t!("common-download")
                                    })
                                    .outline()
                                    .small()
                                    .icon(if is_dl {
                                        IconName::Close
                                    } else {
                                        IconName::Download
                                    })
                                    .w_fill()
                                    .clicked()
                                {
                                    action = Some(NowPlayingAction::Download);
                                }
                            });

                            // Secondary actions row
                            ui.flow().w_fill().gap(6).children(|ui| {
                                if ui
                                    .button(t!("common-add-playlist"))
                                    .ghost()
                                    .small()
                                    .icon(IconName::FolderPlus)
                                    .clicked()
                                {
                                    action = Some(NowPlayingAction::AddPlaylist);
                                }
                                if ui
                                    .button(t!("now-playing-view-parts"))
                                    .ghost()
                                    .small()
                                    .icon(IconName::ListOrdered)
                                    .clicked()
                                {
                                    action = Some(NowPlayingAction::OpenParts);
                                }
                                if ui
                                    .button(t!("now-playing-copy-bv"))
                                    .ghost()
                                    .small()
                                    .icon(IconName::Copy)
                                    .clicked()
                                {
                                    action = Some(NowPlayingAction::CopyBv);
                                }
                            });
                        });

                    // Right: Tabbed Lyrics & Play Queue Card
                    ui.card().w_fill().min_w(280).h(page_h).children(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(8)
                            .children(|ui| {
                                ui.segmented(&mut active_np_tab)
                                    .small()
                                    .aria_label(t!("nav-now-playing"))
                                    .children(|g| {
                                        g.item(NowPlayingTab::Lyrics, t!("now-playing-tab-lyrics"))
                                            .icon(IconName::MusicNote);
                                        g.item(NowPlayingTab::Queue, t!("nav-queue"))
                                            .icon(IconName::List)
                                            .when(queue_len > 0, |it| it.badge(queue_len));
                                    });

                                if active_np_tab == NowPlayingTab::Lyrics {
                                    ui.flow().gap(4).children(|ui| {
                                        if let LyricStatus::Loaded(ref doc) = state.lyric_status {
                                            if doc.synced {
                                                if ui
                                                    .button(t!(
                                                        "now-playing-lyric-offset-step-back"
                                                    ))
                                                    .ghost()
                                                    .small()
                                                    .tooltip(t!("now-playing-lyric-offset-earlier"))
                                                    .clicked()
                                                {
                                                    action =
                                                        Some(NowPlayingAction::AdjustOffset(-0.5));
                                                }
                                                let off_variant = if lyric_offset.abs() >= 0.05 {
                                                    ButtonVariant::Outline
                                                } else {
                                                    ButtonVariant::Ghost
                                                };
                                                let sign =
                                                    if lyric_offset >= 0.05 { "+" } else { "" };
                                                let display_off = if lyric_offset.abs() < 0.05 {
                                                    0.0
                                                } else {
                                                    lyric_offset
                                                };
                                                let mut off_buf = StackBuf::<24>::new();
                                                let _ = write!(off_buf, "{sign}{display_off:.1}");
                                                if ui
                                                    .button(t!(
                                                        "now-playing-lyric-offset-value",
                                                        seconds = off_buf.as_str()
                                                    ))
                                                    .variant(off_variant)
                                                    .small()
                                                    .tooltip(t!("now-playing-lyric-offset-reset"))
                                                    .clicked()
                                                {
                                                    action = Some(NowPlayingAction::ResetOffset);
                                                }
                                                if ui
                                                    .button(t!(
                                                        "now-playing-lyric-offset-step-forward"
                                                    ))
                                                    .ghost()
                                                    .small()
                                                    .tooltip(t!("now-playing-lyric-offset-later"))
                                                    .clicked()
                                                {
                                                    action =
                                                        Some(NowPlayingAction::AdjustOffset(0.5));
                                                }
                                                if ui
                                                    .button(if lyric_full {
                                                        t!("now-playing-lyric-sync-btn")
                                                    } else {
                                                        t!("now-playing-lyric-full-btn")
                                                    })
                                                    .variant(if lyric_full {
                                                        ButtonVariant::Primary
                                                    } else {
                                                        ButtonVariant::Outline
                                                    })
                                                    .small()
                                                    .clicked()
                                                {
                                                    action = Some(NowPlayingAction::ToggleFullView);
                                                }
                                            }
                                            if ui
                                                .button(t!("now-playing-lyric-copy-all"))
                                                .ghost()
                                                .small()
                                                .icon(IconName::Copy)
                                                .icon_only()
                                                .tooltip(t!("now-playing-lyric-copy-all"))
                                                .clicked()
                                            {
                                                let est: usize = doc
                                                    .lines
                                                    .iter()
                                                    .map(|l| {
                                                        l.text.len()
                                                            + l.translation
                                                                .as_ref()
                                                                .map_or(0, |t| t.len() + 1)
                                                            + 1
                                                    })
                                                    .sum();
                                                let mut full_text = String::with_capacity(est);
                                                for line in &doc.lines {
                                                    if !full_text.is_empty() {
                                                        full_text.push('\n');
                                                    }
                                                    full_text.push_str(&line.text);
                                                    if let Some(ref tr) = line.translation {
                                                        full_text.push('\n');
                                                        full_text.push_str(tr);
                                                    }
                                                }
                                                ui.copy_text(&full_text);
                                                action = Some(NowPlayingAction::CopyLyrics);
                                            }
                                        }
                                        if ui
                                            .button(t!("now-playing-lyric-manual-btn"))
                                            .outline()
                                            .small()
                                            .icon(IconName::Search)
                                            .clicked()
                                        {
                                            action = Some(NowPlayingAction::OpenManualMatch);
                                        }
                                        if !matches!(state.lyric_status, LyricStatus::Idle)
                                            && ui
                                                .button(t!("now-playing-lyric-close-btn"))
                                                .ghost()
                                                .small()
                                                .icon(IconName::Close)
                                                .icon_only()
                                                .tooltip(t!("now-playing-lyric-close-btn"))
                                                .clicked()
                                        {
                                            action = Some(NowPlayingAction::DismissLyrics);
                                        }
                                    });
                                } else if ui
                                    .button(repeat_mode_msg(repeat_mode))
                                    .ghost()
                                    .small()
                                    .icon(repeat_mode_icon(repeat_mode))
                                    .clicked()
                                {
                                    action = Some(NowPlayingAction::CycleRepeat);
                                }
                            });

                        ui.separator();

                        if active_np_tab == NowPlayingTab::Queue {
                            if state.queue.is_empty() {
                                ui.column().w_fill().fill().justify_center().children(|ui| {
                                    ui.empty(t!("now-playing-up-next-title"))
                                        .icon(IconName::MusicNote)
                                        .description(t!("now-playing-up-next-empty"));
                                });
                            } else if let Some(q_act) = render_track_list(
                                state,
                                ui,
                                &state.queue,
                                clean,
                                &TrackListContext::Queue,
                                None,
                            ) {
                                action = Some(NowPlayingAction::QueueRow(q_act));
                            }
                        } else {
                            // Main lyrics display (borrows `&state.lyric_status` directly, with
                            // zero cloning).
                            match &state.lyric_status {
                                LyricStatus::Idle => {
                                    let desc = if lyrics_off {
                                        t!("now-playing-lyric-closed")
                                    } else {
                                        t!("now-playing-lyric-not-found")
                                    };
                                    ui.column().w_fill().fill().justify_center().children(|ui| {
                                        ui.empty(desc).icon(IconName::MusicNote).children(|ui| {
                                            ui.row().gap(8).children(|ui| {
                                                if ui
                                                    .button(t!("now-playing-lyric-enable-btn"))
                                                    .outline()
                                                    .small()
                                                    .icon(IconName::Refresh)
                                                    .clicked()
                                                {
                                                    action = Some(NowPlayingAction::EnableLyrics);
                                                }
                                                if ui
                                                    .button(t!("now-playing-lyric-manual-btn"))
                                                    .ghost()
                                                    .small()
                                                    .icon(IconName::Search)
                                                    .clicked()
                                                {
                                                    action =
                                                        Some(NowPlayingAction::OpenManualMatch);
                                                }
                                            });
                                        });
                                    });
                                }
                                LyricStatus::Loading => {
                                    ui.column().w_fill().fill().justify_center().children(|ui| {
                                        loading_spinner_py(
                                            ui,
                                            t!("now-playing-lyric-loading"),
                                            16.0,
                                            false,
                                        );
                                    });
                                }
                                LyricStatus::NotFound => {
                                    ui.column().w_fill().fill().justify_center().children(|ui| {
                                        ui.empty(t!("now-playing-lyric-not-found"))
                                            .icon(IconName::MusicNote)
                                            .children(|ui| {
                                                ui.row().gap(8).children(|ui| {
                                                    if ui
                                                        .button(t!("now-playing-lyric-manual-btn"))
                                                        .outline()
                                                        .small()
                                                        .icon(IconName::Search)
                                                        .clicked()
                                                    {
                                                        action =
                                                            Some(NowPlayingAction::OpenManualMatch);
                                                    }
                                                    if ui
                                                        .button(t!("now-playing-lyric-close-btn"))
                                                        .ghost()
                                                        .small()
                                                        .icon(IconName::Close)
                                                        .clicked()
                                                    {
                                                        action =
                                                            Some(NowPlayingAction::DismissLyrics);
                                                    }
                                                });
                                            });
                                    });
                                }
                                LyricStatus::Loaded(doc) => {
                                    let active_idx = if doc.synced {
                                        active_lyric_index(&doc.lines, play_pos, lyric_offset)
                                    } else {
                                        None
                                    };

                                    if doc.synced && !lyric_full {
                                        let cur = active_idx.unwrap_or(0);
                                        let start = cur.saturating_sub(3);
                                        let end = (cur + 7).min(doc.lines.len());

                                        ui.column()
                                            .w_fill()
                                            .fill()
                                            .justify_center()
                                            .py(18)
                                            .px(12)
                                            .gap(8)
                                            .items_center()
                                            .children(|ui| {
                                                for (idx, line) in doc
                                                    .lines
                                                    .iter()
                                                    .enumerate()
                                                    .take(end)
                                                    .skip(start)
                                                {
                                                    let is_cur = active_idx == Some(idx);
                                                    let base_size = if is_cur {
                                                        20
                                                    } else if idx.abs_diff(cur) <= 1 {
                                                        15
                                                    } else {
                                                        14
                                                    };
                                                    ui.key(("lrc_focus", idx), |ui| {
                                                        if let Some(seek_to) = render_lyric_row(
                                                            ui,
                                                            line,
                                                            LyricRowOpts {
                                                                is_cur,
                                                                interactive: true,
                                                                centered: true,
                                                                text_size: base_size,
                                                                hover_bg,
                                                                accent,
                                                                offset: lyric_offset,
                                                            },
                                                        ) {
                                                            action = Some(NowPlayingAction::Seek(
                                                                seek_to,
                                                            ));
                                                        }
                                                    });
                                                }
                                            });
                                    } else {
                                        // Virtualized full-text lyrics view with smooth auto-scroll
                                        // on active line change.
                                        let list_resp = ui
                                            .list(doc.lines.len())
                                            .estimated_row_height(32.0)
                                            .scrollbar_gutter()
                                            .scroll_smooth()
                                            .fill()
                                            .row_key(|idx| idx)
                                            .show(|ui, idx| {
                                                let line = &doc.lines[idx];
                                                let is_cur = active_idx == Some(idx);
                                                let base_size = if is_cur { 16 } else { 14 };
                                                if let Some(seek_to) = render_lyric_row(
                                                    ui,
                                                    line,
                                                    LyricRowOpts {
                                                        is_cur,
                                                        interactive: doc.synced,
                                                        centered: false,
                                                        text_size: base_size,
                                                        hover_bg,
                                                        accent,
                                                        offset: lyric_offset,
                                                    },
                                                ) {
                                                    action = Some(NowPlayingAction::Seek(seek_to));
                                                }
                                            });

                                        if let Some(cur) = active_idx
                                            && next_scrolled_lyric_key != Some((lyric_req_id, cur))
                                        {
                                            ui.scroll_to_row(&list_resp, cur);
                                            next_scrolled_lyric_key = Some((lyric_req_id, cur));
                                        }
                                    }
                                }
                            }
                        }
                    });
                });
        }

        if active_np_tab != NowPlayingTab::Lyrics || !lyric_full {
            next_scrolled_lyric_key = None;
        }
        self.now_playing_tab = active_np_tab;
        self.last_scrolled_lyric_key = next_scrolled_lyric_key;

        if let Some(act) = action {
            match act {
                NowPlayingAction::ToggleFav => {
                    if let Some(t) = self.state.current_track.clone() {
                        self.state.toggle_favorite(t);
                    }
                }
                NowPlayingAction::Download => {
                    if let Some(t) = self.state.current_track.clone() {
                        if self.state.is_downloading(&t.bvid, t.page) {
                            self.state.cancel_download(&t.bvid, t.page);
                        } else {
                            self.state.download_track(t);
                        }
                    }
                }
                NowPlayingAction::AddPlaylist => {
                    if let Some(t) = self.state.current_track.clone() {
                        self.open_add_to_playlist_dialog(ui, t);
                    }
                }
                NowPlayingAction::OpenParts => {
                    if let Some(bvid) = self.state.current_track.as_ref().map(|t| t.bvid.clone()) {
                        self.state.open_bvid_detail(&bvid);
                    }
                }
                NowPlayingAction::CopyBv => {
                    if let Some(bvid) = self.state.current_track.as_ref().map(|t| t.bvid.clone()) {
                        self.copy_bvid_toast(ui, &bvid);
                    }
                }
                NowPlayingAction::AdjustOffset(delta) => self.state.adjust_lyric_offset(delta),
                NowPlayingAction::ResetOffset => self.state.reset_lyric_offset(),
                NowPlayingAction::ToggleFullView => {
                    self.state.lyric_full_view = !self.state.lyric_full_view;
                    self.last_scrolled_lyric_key = None;
                }
                NowPlayingAction::CopyLyrics => {
                    self.state
                        .set_toast(t!("now-playing-lyric-copied").to_string());
                }
                NowPlayingAction::OpenManualMatch => self.state.lyric_manual_open = true,
                NowPlayingAction::DismissLyrics => self.state.dismiss_current_lyrics(),
                NowPlayingAction::EnableLyrics => self.state.set_lyrics_enabled(true),
                NowPlayingAction::CycleRepeat => self.state.cycle_repeat_mode(),
                NowPlayingAction::Seek(pos) => self.state.audio.seek(pos),
                NowPlayingAction::QueueRow(q_act) => {
                    self.apply_track_list_action(ui, q_act, &TrackListContext::Queue, |st| {
                        &st.queue
                    });
                }
            }
        }
    }
}
