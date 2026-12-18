//! Persistent full-mode player bar, compact mini player, and floating desktop lyrics.

use cpui::{Align, ButtonVariant, Color, CursorIcon, IconName, TextScale, Ui, t};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use crate::lyrics::{LyricStatus, active_lyric_index};
use crate::models::{DisplayDuration, Track};
use crate::state::{AppState, NavTab};
use crate::ui::BlmApp;
use crate::ui::actions::AppAction;
use crate::ui::theme::hover_bg;
use crate::ui::widgets::{
    StackBuf, fav_icon_btn, ghost_icon_btn, render_cover, render_repeat_mode_btn,
};

enum OverlayAction {
    Prev,
    Toggle,
    Next,
    AdjustOffset(f64),
    ResetOffset,
    Lock,
    Close,
}

fn render_track_summary(state: &AppState, ui: &mut Ui<'_>, track: &Track, clean: bool) {
    render_cover(state, ui, &track.cover_url, 52.0, 52.0);
    ui.column().w_fill().min_w(0).gap(2).children(|ui| {
        ui.text(track.display_title(clean))
            .font_semibold()
            .truncate()
            .w_fill();
        ui.text(&track.artist).text_sm().muted().truncate().w_fill();
    });
}

impl BlmApp {
    fn effective_duration(&self) -> f64 {
        if self.state.audio_snap.duration_secs > 0.5 {
            self.state.audio_snap.duration_secs
        } else {
            self.state
                .current_track
                .as_ref()
                .map(|t| t.duration_secs as f64)
                .unwrap_or(0.0)
        }
    }

    /// Shared zero-allocation transport controls (`Repeat`, `Prev`, `Play/Pause`, `Next`).
    fn render_transport_controls(&self, ui: &mut Ui<'_>, small: bool) {
        let is_playing = self.state.audio_snap.is_playing;
        let loading = self.state.loading_track;
        let repeat_mode = self.state.persisted.settings.repeat_mode;

        render_repeat_mode_btn(repeat_mode, ui);

        ui.button(t!("common-prev"))
            .ghost()
            .when(small, |b| b.small())
            .icon(IconName::SkipBack)
            .icon_only()
            .tooltip(t!("common-prev"))
            .action(AppAction::PrevTrack);

        let play_icon = if is_playing {
            IconName::Pause
        } else {
            IconName::Play
        };
        let play_lbl = if is_playing {
            t!("common-pause")
        } else {
            t!("common-play")
        };
        ui.button(&play_lbl)
            .primary()
            .when(small, |b| b.small())
            .icon(play_icon)
            .icon_only()
            .tooltip(&play_lbl)
            .loading(loading)
            .action(AppAction::PlayPause);

        ui.button(t!("common-next"))
            .ghost()
            .when(small, |b| b.small())
            .icon(IconName::SkipForward)
            .icon_only()
            .tooltip(t!("common-next"))
            .action(AppAction::NextTrack);
    }

    /// Shared zero-allocation progress row with throttled seeking (100 ms while dragging and a
    /// final seek on release).
    fn render_progress_row(&mut self, ui: &mut Ui<'_>, time_w: f32, max_w: Option<f32>) {
        let is_loaded = self.state.audio_snap.is_loaded;
        let duration = self.effective_duration();
        let snap_key = self.state.audio_snap.track_key.as_deref().unwrap_or("");
        if let Some((ref preview_key, _)) = self.seek_preview
            && (!is_loaded || preview_key != snap_key)
        {
            self.seek_preview = None;
            self.progress_pressed = false;
        }
        let max_slider = duration.max(1.0);
        let mut slider_pos = self
            .seek_preview
            .as_ref()
            .map(|(_, p)| *p)
            .unwrap_or(self.state.audio_snap.position_secs)
            .min(max_slider);

        let time_color = ui.theme().muted_foreground;
        let mut row = ui.row().w_fill().items_center().gap(10);
        if let Some(mw) = max_w {
            row = row.max_w(mw);
        }
        row.children(|ui| {
            ui.text(DisplayDuration(slider_pos as u64))
                .text_size(12)
                .text_color(time_color)
                .tabular_nums(true)
                .w(time_w);

            let slider_resp = ui
                .slider(&mut slider_pos, 0.0..=max_slider)
                .aria_label(t!("aria-progress"))
                .disabled(!is_loaded || duration <= 0.5)
                .w_fill()
                .response();
            let pressed = slider_resp.pressed();
            if slider_resp.changed() && is_loaded {
                match self.seek_preview {
                    Some((ref k, ref mut p)) if k == snap_key => *p = slider_pos,
                    _ => self.seek_preview = Some((snap_key.to_string(), slider_pos)),
                }
                // Only scrub the audio live while actively dragging. The initial
                // press just records the preview, so a plain click results in a
                // single seek on release instead of the press-then-release double
                // seek that audibly replayed a short slice.
                if pressed
                    && self.progress_pressed
                    && duration > 0.5
                    && self.last_seek_sent.elapsed() >= Duration::from_millis(100)
                {
                    self.last_seek_sent = Instant::now();
                    self.state.audio.seek(slider_pos);
                }
            }
            if !pressed
                && let Some((preview_key, final_pos)) = self.seek_preview.take()
                && duration > 0.5
                && is_loaded
                && preview_key == snap_key
            {
                self.last_seek_sent = Instant::now();
                let target = final_pos.min((duration - 0.25).max(0.0));
                self.state.audio.seek(target);
            }
            self.progress_pressed = pressed;

            ui.text(DisplayDuration(duration as u64))
                .text_size(12)
                .text_color(time_color)
                .tabular_nums(true)
                .w(time_w);
        });
    }

    /// Shared mute icon button + volume slider.
    fn render_volume_controls(&mut self, ui: &mut Ui<'_>, slider_w: f32) {
        let mut vol = self.state.persisted.settings.volume;
        let vol_icon = if vol <= 0.001 {
            IconName::VolumeOff
        } else if vol < 0.5 {
            IconName::Volume
        } else {
            IconName::VolumeHigh
        };
        if vol <= 0.001 {
            ui.button(t!("common-unmute"))
                .ghost()
                .small()
                .icon(vol_icon)
                .icon_only()
                .tooltip(t!("common-unmute"))
                .action(AppAction::ToggleMute);
        } else {
            ui.button(t!("common-mute"))
                .ghost()
                .small()
                .icon(vol_icon)
                .icon_only()
                .tooltip(t!("common-mute"))
                .action(AppAction::ToggleMute);
        }

        if ui
            .slider(&mut vol, 0.0..=1.0)
            .aria_label(t!("aria-volume"))
            .w(slider_w)
            .changed()
        {
            self.state.set_volume(vol);
        }
    }

    pub(super) fn render_player_bar(&mut self, ui: &mut Ui<'_>) {
        let clean = self.state.persisted.settings.clean_titles;
        let theme = ui.theme();
        let hover_bg = hover_bg(&theme);

        let mut goto_now_playing = false;
        let mut toggle_fav_current = false;

        let bar_h = (crate::ui::PLAYER_BAR_BASE_HEIGHT * self.state.ui_scale()).round();
        ui.separator();
        ui.row()
            .w_fill()
            .h(bar_h)
            .px(16)
            .gap(18)
            .items_center()
            .bg_surface()
            .children(|ui| {
                // Left: Current track info
                ui.row()
                    .w_fill()
                    .min_w(100)
                    .max_w(270)
                    .items_center()
                    .gap(10)
                    .children(|ui| {
                        if let Some(ref track) = self.state.current_track {
                            let (_, cover_resp) = ui
                                .row()
                                .items_center()
                                .gap(10)
                                .p(4)
                                .rounded_md()
                                .w_fill()
                                .min_w(0)
                                .hover(|s| s.bg(hover_bg))
                                .children_with_response(|ui| {
                                    render_track_summary(&self.state, ui, track, clean);
                                });
                            if cover_resp.hovered() {
                                ui.set_cursor(CursorIcon::Pointer);
                            }
                            if cover_resp.clicked() {
                                goto_now_playing = true;
                            }
                            if fav_icon_btn(
                                ui,
                                self.state.is_favorite(&track.bvid, track.page, track.cid),
                            ) {
                                toggle_fav_current = true;
                            }
                        } else {
                            render_cover(&self.state, ui, "", 52.0, 52.0);
                            ui.column().w_fill().min_w(0).gap(2).children(|ui| {
                                ui.text("blm-rs").font_semibold().truncate().w_fill();
                                ui.text(t!("player-idle-hint"))
                                    .text_sm()
                                    .muted()
                                    .truncate()
                                    .w_fill();
                            });
                        }
                    });

                // Center: Transport + Progress Slider
                ui.column()
                    .w_fill()
                    .min_w(0)
                    .items_center()
                    .gap(6)
                    .children(|ui| {
                        ui.row().items_center().gap(10).children(|ui| {
                            self.render_transport_controls(ui, false);
                        });
                        self.render_progress_row(ui, 42.0, Some(540.0));
                    });

                // Right: Volume, Desktop Lyrics, Queue & Mini Mode
                ui.row().items_center().gap(6).children(|ui| {
                    self.render_volume_controls(ui, 72.0);

                    let lrc_lbl = if self.desktop_lyrics_open {
                        t!("tray-hide-lyrics")
                    } else {
                        t!("tray-show-lyrics")
                    };
                    ui.button(&lrc_lbl)
                        .variant(if self.desktop_lyrics_open {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Ghost
                        })
                        .small()
                        .icon(IconName::FloatingWindow)
                        .icon_only()
                        .tooltip(&lrc_lbl)
                        .action(AppAction::ToggleDesktopLyrics);

                    if self.desktop_lyrics_open
                        && self.desktop_lyrics_locked
                        && ui
                            .button(t!("tray-unlock-lyrics"))
                            .outline()
                            .small()
                            .icon(IconName::Unlock)
                            .icon_only()
                            .tooltip(t!("tray-unlock-lyrics"))
                            .clicked()
                    {
                        self.desktop_lyrics_locked = false;
                        self.sync_tray_menu();
                        self.state.trigger_wake();
                    }

                    if ghost_icon_btn(ui, t!("nav-queue"), IconName::List) {
                        if self.state.active_tab == NavTab::Queue {
                            self.state.active_tab = if self.last_non_queue_tab == NavTab::Queue {
                                NavTab::Discover
                            } else {
                                self.last_non_queue_tab
                            };
                        } else {
                            self.state.active_tab = NavTab::Queue;
                        }
                    }

                    ui.button(t!("common-mini"))
                        .outline()
                        .small()
                        .icon(IconName::Shrink)
                        .action(AppAction::ToggleMini);
                });
            });

        if goto_now_playing {
            self.state.active_tab = NavTab::NowPlaying;
        }
        if toggle_fav_current {
            self.toggle_current_favorite();
        }
    }

    fn toggle_current_favorite(&mut self) {
        if let Some(t) = self.state.current_track.clone() {
            self.state.toggle_favorite(t);
        }
    }

    /// Compact, distraction-free pure-listening mini player mode.
    pub(super) fn render_mini_player(&mut self, ui: &mut Ui<'_>) {
        let clean = self.state.persisted.settings.clean_titles;
        let accent = ui.theme().accent;
        let mut toggle_fav_current = false;

        ui.column()
            .fill()
            .p(14)
            .gap(10)
            .bg_surface()
            .children(|ui| {
                // Top compact header
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0)
                            .items_center()
                            .gap(6)
                            .children(|ui| {
                                ui.icon(IconName::Headphones).size(15).text_color(accent);
                                ui.text(t!("player-mini-title")).text_sm().font_semibold();
                                if !self.state.current_quality_label.is_empty() {
                                    ui.text(&self.state.current_quality_label)
                                        .text_size(11)
                                        .muted()
                                        .truncate()
                                        .w_fill();
                                }
                            });
                        ui.row().items_center().gap(4).children(|ui| {
                            let pin_lbl = if self.always_on_top {
                                t!("common-pinned")
                            } else {
                                t!("common-pin")
                            };
                            if ui
                                .button(&pin_lbl)
                                .variant(if self.always_on_top {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Ghost
                                })
                                .small()
                                .icon(IconName::Pin)
                                .icon_only()
                                .tooltip(&pin_lbl)
                                .clicked()
                            {
                                self.always_on_top = !self.always_on_top;
                                ui.set_always_on_top(self.always_on_top);
                            }
                            ui.button(t!("common-full"))
                                .outline()
                                .small()
                                .icon(IconName::Expand)
                                .action(AppAction::ToggleMini);
                        });
                    });

                // Cover + Track Info
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    if let Some(ref track) = self.state.current_track {
                        render_track_summary(&self.state, ui, track, clean);
                        if fav_icon_btn(
                            ui,
                            self.state.is_favorite(&track.bvid, track.page, track.cid),
                        ) {
                            toggle_fav_current = true;
                        }
                    } else {
                        render_cover(&self.state, ui, "", 52.0, 52.0);
                        ui.column().w_fill().gap(2).children(|ui| {
                            ui.text(t!("player-mini-empty-title")).font_semibold();
                            ui.text(t!("player-mini-empty-hint")).text_sm().muted();
                        });
                    }
                });

                self.render_progress_row(ui, 38.0, None);

                // Bottom transport + volume
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            self.render_transport_controls(ui, true);
                        });
                        ui.row().items_center().gap(6).children(|ui| {
                            self.render_volume_controls(ui, 90.0);
                        });
                    });
            });

        if toggle_fav_current {
            self.toggle_current_favorite();
        }
    }

    /// Native borderless, transparent, always-on-top desktop floating lyrics overlay.
    pub(super) fn render_desktop_lyrics_window(&mut self, ui: &mut Ui<'_>) {
        if self.applied_lyrics_locked != self.desktop_lyrics_locked {
            self.applied_lyrics_locked = self.desktop_lyrics_locked;
            ui.set_click_through(self.desktop_lyrics_locked);
        }
        if self.applied_language == self.state.persisted.settings.language
            && self.applied_overlay_language != self.applied_language
        {
            self.applied_overlay_language = self.applied_language.clone();
            ui.set_title(t!("player-desktop-lyrics-window-title").to_string());
        }
        let want_scale = self.state.clamped_text_scale();
        if (want_scale - self.applied_overlay_text_scale).abs() > 0.005 {
            self.applied_overlay_text_scale = want_scale;
            ui.set_text_scale(TextScale::Fixed(want_scale));
            ui.set_window_size(
                (720.0 * want_scale.max(1.0)).round(),
                (122.0 * want_scale.max(1.0)).round(),
            );
        }

        let play_pos = self.state.audio_snap.position_secs;
        let offset = self.state.current_lyric_offset();

        // Schedule the next frame right before the next lyric line boundary; the audio thread
        // wakes on seek/pause/end.
        if self.state.audio_snap.is_playing
            && let LyricStatus::Loaded(ref doc) = self.state.lyric_status
            && doc.synced
        {
            let next_line_time = match active_lyric_index(&doc.lines, play_pos, offset) {
                Some(idx) => doc.lines.get(idx + 1).map(|l| l.time_secs),
                None => doc.lines.first().map(|l| l.time_secs),
            };
            let delay_ms = match next_line_time {
                Some(next_t) => {
                    let remain_secs = (next_t - (play_pos - offset)).max(0.0);
                    ((remain_secs * 1000.0) as u64).clamp(50, 2500)
                }
                None => 2500,
            };
            ui.request_repaint_after(Duration::from_millis(delay_ms));
        }

        // Always use the bright dark-mode accent on the dark translucent overlay; it stays
        // legible even in Light mode.
        let accent =
            crate::ui::theme::preset_accent(self.state.persisted.settings.theme_preset, true);
        let locked = self.desktop_lyrics_locked;
        let is_playing = self.state.audio_snap.is_playing;
        let clean = self.state.persisted.settings.clean_titles;
        let synced_lyrics =
            matches!(self.state.lyric_status, LyricStatus::Loaded(ref doc) if doc.synced);

        let bg_color = Color::hex(0x0E0F14).alpha(if locked { 0.58 } else { 0.84 });

        let mut act: Option<OverlayAction> = None;

        ui.column()
            .fill()
            .px(18)
            .py(8)
            .gap(4)
            .rounded(14)
            .bg(bg_color)
            .items_center()
            .justify_center()
            .children(|ui| {
                if !locked {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .children(|ui| {
                            let (_, drag_hdr) = ui
                                .row()
                                .w_fill()
                                .items_center()
                                .children_with_response(|ui| {
                                    ui.text("blm-rs")
                                        .text_size(11)
                                        .text_color(Color::hex(0xFFFFFF).alpha(0.52));
                                });
                            if drag_hdr.pressed() {
                                ui.drag_window();
                            }

                            ui.row().items_center().gap(2).children(|ui| {
                                if ghost_icon_btn(ui, t!("common-prev"), IconName::SkipBack) {
                                    act = Some(OverlayAction::Prev);
                                }
                                let (play_lbl, play_icon) = if is_playing {
                                    (t!("common-pause"), IconName::Pause)
                                } else {
                                    (t!("common-play"), IconName::Play)
                                };
                                if ghost_icon_btn(ui, play_lbl, play_icon) {
                                    act = Some(OverlayAction::Toggle);
                                }
                                if ghost_icon_btn(ui, t!("common-next"), IconName::SkipForward) {
                                    act = Some(OverlayAction::Next);
                                }
                                if synced_lyrics {
                                    if ui
                                        .button(t!("now-playing-lyric-offset-step-back"))
                                        .ghost()
                                        .small()
                                        .tooltip(t!("now-playing-lyric-offset-earlier"))
                                        .clicked()
                                    {
                                        act = Some(OverlayAction::AdjustOffset(-0.5));
                                    }
                                    let off_variant = if offset.abs() >= 0.05 {
                                        ButtonVariant::Outline
                                    } else {
                                        ButtonVariant::Ghost
                                    };
                                    let sign = if offset >= 0.05 { "+" } else { "" };
                                    let display_off =
                                        if offset.abs() < 0.05 { 0.0 } else { offset };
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
                                        act = Some(OverlayAction::ResetOffset);
                                    }
                                    if ui
                                        .button(t!("now-playing-lyric-offset-step-forward"))
                                        .ghost()
                                        .small()
                                        .tooltip(t!("now-playing-lyric-offset-later"))
                                        .clicked()
                                    {
                                        act = Some(OverlayAction::AdjustOffset(0.5));
                                    }
                                }
                                if ghost_icon_btn(ui, t!("tray-lock-lyrics"), IconName::Lock) {
                                    act = Some(OverlayAction::Lock);
                                }
                                if ghost_icon_btn(ui, t!("common-close"), IconName::Close) {
                                    act = Some(OverlayAction::Close);
                                }
                            });
                        });
                }

                // Zero-allocation lyric rendering borrowing directly from `AppState`
                let (_, lyric_resp) = ui
                    .column()
                    .w_fill()
                    .min_w(0)
                    .gap(2)
                    .items_center()
                    .justify_center()
                    .children_with_response(|ui| {
                        let idle_msg = t!("player-desktop-lyrics-idle");
                        let (primary_str, sub_str): (Option<&str>, Option<&str>) = match &self
                            .state
                            .lyric_status
                        {
                            LyricStatus::Loaded(doc) if doc.synced => {
                                let line = active_lyric_index(&doc.lines, play_pos, offset)
                                    .and_then(|idx| doc.lines.get(idx))
                                    .or_else(|| doc.lines.first());
                                match line {
                                    Some(l) => (Some(l.text.as_str()), l.translation.as_deref()),
                                    None => (Some(""), None),
                                }
                            }
                            _ => match self.state.current_track {
                                Some(ref tr) => {
                                    (Some(tr.display_title(clean)), Some(tr.artist.as_str()))
                                }
                                None => (None, None),
                            },
                        };

                        let primary = match primary_str {
                            Some(s) => ui.text(s),
                            None => ui.text(&idle_msg),
                        };
                        primary
                            .text_size(24)
                            .font_bold()
                            .text_color(accent)
                            .w_fill()
                            .text_align(Align::Center)
                            .truncate();

                        if let Some(sub) = sub_str
                            && !sub.trim().is_empty()
                        {
                            ui.text(sub)
                                .text_size(14)
                                .text_color(Color::hex(0xF0F0F8).alpha(0.86))
                                .w_fill()
                                .text_align(Align::Center)
                                .truncate();
                        }
                    });

                if !locked && lyric_resp.pressed() {
                    ui.drag_window();
                }
            });

        if let Some(a) = act {
            match a {
                OverlayAction::Prev => self.state.prev_track(),
                OverlayAction::Toggle => self.state.toggle_play_pause(),
                OverlayAction::Next => self.state.next_track(),
                OverlayAction::AdjustOffset(delta) => {
                    self.state.adjust_lyric_offset(delta);
                    ui.request_repaint();
                }
                OverlayAction::ResetOffset => {
                    self.state.reset_lyric_offset();
                    ui.request_repaint();
                }
                OverlayAction::Lock => {
                    self.desktop_lyrics_locked = true;
                    self.applied_lyrics_locked = true;
                    ui.set_click_through(true);
                    self.sync_tray_menu();
                    ui.request_repaint();
                }
                OverlayAction::Close => {
                    self.reset_desktop_lyrics_state();
                    self.sync_tray_menu();
                    ui.close_window();
                }
            }
        }
    }
}
