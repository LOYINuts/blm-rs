//! Shared zero-clone CPUI widgets: covers, Repeat-1 accessible custom `Widget`,
//! compact icon-button helpers, and virtualized track/search lists with `row_key`,
//! `scrollbar_gutter`, hover states, and native right-click `context_menu`.

use std::path::PathBuf;

use cpui::accesskit::Role;
use cpui::i18n::Message;
use cpui::{
    Align, Bitmap, ButtonVariant, Color, CursorIcon, IconName, Key, Rect, Response, Ui, Widget, t,
};

use crate::i18n::{play_count_msg, repeat_mode_msg};
use crate::models::{DisplayDuration, RepeatMode, SearchItem, Track};
use crate::state::AppState;
use crate::ui::actions::AppAction;
use crate::ui::theme::{hover_bg, repeat_mode_icon};
use crate::ui::{BlmApp, TrackListContext};

pub(super) enum CommonListAction {
    PlayAt(usize),
    ToggleFav(usize),
    Download(usize),
    AddPlaylist(usize),
    OpenParts(String),
    CopyBv(String),
}

pub(super) enum SearchListAction {
    Common(CommonListAction),
    AddQueue(usize),
}

pub(super) enum TrackListAction {
    Common(CommonListAction),
    RemoveQueue(usize),
    RemovePlaylist(usize),
}

pub(super) struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    pub(super) fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    pub(super) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> std::fmt::Write for StackBuf<N> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let bytes = s.as_bytes();
        let avail = N.saturating_sub(self.len);
        if bytes.len() > avail {
            return Err(std::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

/// Polls a finished CPUI file dialog result and returns only its first selected path without
/// allocating an intermediate `Vec<PathBuf>`.
pub(super) fn picked_file_path(ui: &mut Ui<'_>, id: &str) -> Option<PathBuf> {
    ui.file_dialog_result(id)
        .and_then(|paths| paths.first())
        .cloned()
}

/// Centered full-height loading indicator shared across pages.
pub(super) fn loading_spinner(ui: &mut Ui<'_>, label: Message<'_>) {
    ui.row().fill().center().gap(10).children(|ui| {
        ui.spinner();
        ui.text(&label).muted();
    });
}

/// Padded loading indicator inside cards or dialogs.
pub(super) fn loading_spinner_py(ui: &mut Ui<'_>, label: Message<'_>, py: f32, small_text: bool) {
    ui.row().w_fill().py(py).center().gap(8).children(|ui| {
        ui.spinner();
        ui.text(&label).when(small_text, |t| t.text_sm()).muted();
    });
}

/// Shared page header with a truncatable title and optional subtitle on the left, plus a
/// wrapping action slot on the right.
pub(super) fn page_header(
    ui: &mut Ui<'_>,
    title: Message<'_>,
    subtitle: Option<Message<'_>>,
    right_ui: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .gap(12)
        .items_center()
        .justify_between()
        .flex_wrap()
        .children(|ui| {
            ui.column().w_fill().min_w(180).gap(2).children(|ui| {
                ui.heading(&title).truncate().w_fill();
                if let Some(sub) = subtitle {
                    ui.text(&sub).text_sm().muted().truncate().w_fill();
                }
            });
            ui.flow().gap(8).items_center().children(right_ui);
        });
}

/// Small icon-only ghost button with matching accessibility label and tooltip.
pub(super) fn ghost_icon_btn(ui: &mut Ui<'_>, label: Message<'_>, icon: IconName) -> bool {
    ui.button(&label)
        .ghost()
        .small()
        .icon(icon)
        .icon_only()
        .tooltip(&label)
        .clicked()
}

/// Small icon-only favorite toggle button (Primary when liked, Ghost otherwise).
pub(super) fn fav_icon_btn(ui: &mut Ui<'_>, is_fav: bool) -> bool {
    let lbl = if is_fav {
        t!("common-unlike")
    } else {
        t!("common-like")
    };
    ui.button(&lbl)
        .variant(if is_fav {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Ghost
        })
        .small()
        .icon(IconName::Heart)
        .icon_only()
        .tooltip(&lbl)
        .clicked()
}

/// Accessible custom CPUI [`Widget`] for Repeat-1 (`SingleLoop`), painting CPUI's built-in
/// `IconName::Repeat` with a centered "1" stroke (since `cpui-icons 0.4` has no `Repeat1` glyph).
struct RepeatOneButton;

impl Widget for RepeatOneButton {
    fn show(self, ui: &mut Ui<'_>) -> Response {
        let lbl = repeat_mode_msg(RepeatMode::SingleLoop);
        let resp = ui
            .canvas(28, 28)
            .focusable()
            .rounded(6)
            .keys(&[Key::Enter, Key::Space])
            .aria_role(Role::Button)
            .aria_label(&lbl)
            .paint(|p| {
                let accent = p.theme().accent;
                if p.response().hovered() {
                    p.rounded(
                        Rect::new(0.0, 0.0, 28.0, 28.0),
                        6.0,
                        p.theme().surface.mix(accent, 0.16),
                    );
                }
                p.icon(IconName::Repeat, Rect::new(6.0, 6.0, 16.0, 16.0), accent);
                p.line((14.0, 11.4), (14.0, 16.6), 1.5, accent);
                p.line((12.7, 12.5), (14.0, 11.4), 1.4, accent);
            });
        if resp.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }
        ui.tooltip(&resp, &lbl);
        if resp.clicked()
            || ui.key_pressed_on(&resp, Key::Enter)
            || ui.key_pressed_on(&resp, Key::Space)
        {
            ui.trigger(AppAction::CycleRepeat);
        }
        resp
    }
}

fn render_cover_box(
    ui: &mut Ui<'_>,
    bmp: Option<Bitmap>,
    w: f32,
    h: f32,
    rounded_lg: bool,
    icon_size: f32,
) {
    let accent = ui.theme().accent;
    let mut box_ui = ui.column().size(w, h).bg_muted();
    box_ui = if rounded_lg {
        box_ui.rounded_lg()
    } else {
        box_ui.rounded_md()
    };
    if let Some(bmp) = bmp {
        let (bw, bh) = bmp.size();
        box_ui.overflow_hidden().center().children(|ui| {
            if bw == 0 || bh == 0 {
                ui.image(&bmp).size(w, h);
            } else {
                // Aspect-fill: preserve the source ratio, overflow is clipped by the box.
                let scale = (w / bw as f32).max(h / bh as f32);
                let img_w = (bw as f32 * scale).max(w);
                let img_h = (bh as f32 * scale).max(h);
                ui.image(&bmp).size(img_w, img_h);
            }
        });
    } else {
        box_ui.center().children(|ui| {
            ui.icon(IconName::MusicNote)
                .size(icon_size)
                .text_color(accent.alpha(0.75));
        });
    }
}

/// Renders a thumbnail cover (`w × h`) with rounded corners or a themed music-note placeholder.
pub(super) fn render_cover(state: &AppState, ui: &mut Ui<'_>, url: &str, w: f32, h: f32) {
    let bmp = state.covers.request_cover(url);
    render_cover_box(ui, bmp, w, h, false, (h * 0.42).clamp(16.0, 42.0));
}

/// Renders a sharp HD cover preserving original aspect ratio inside `(max_w, max_h)`.
pub(super) fn render_cover_hd(
    state: &AppState,
    ui: &mut Ui<'_>,
    url: &str,
    max_w: f32,
    max_h: f32,
) {
    if let Some(bmp) = state.covers.request_hd_cover(url) {
        let (bw, bh) = bmp.size();
        let (fit_w, fit_h) = if bw > 0 && bh > 0 {
            let scale = (max_w / bw as f32).min(max_h / bh as f32);
            ((bw as f32 * scale).round(), (bh as f32 * scale).round())
        } else {
            (max_w, max_h)
        };
        render_cover_box(ui, Some(bmp), fit_w, fit_h, true, 32.0);
    } else {
        let ph_h = (max_w * 0.625).min(max_h);
        render_cover_box(ui, None, max_w, ph_h, true, (ph_h * 0.38).clamp(24.0, 48.0));
    }
}

/// Renders the playback repeat mode button using CPUI built-in icons (and
/// `RepeatOneButton` for `SingleLoop`).
pub(super) fn render_repeat_mode_btn(mode: RepeatMode, ui: &mut Ui<'_>) {
    if mode == RepeatMode::SingleLoop {
        ui.add(RepeatOneButton);
    } else {
        let lbl = repeat_mode_msg(mode);
        ui.button(&lbl)
            .ghost()
            .small()
            .icon(repeat_mode_icon(mode))
            .icon_only()
            .tooltip(&lbl)
            .action(AppAction::CycleRepeat);
    }
}

struct MediaRowMeta<'a> {
    idx: usize,
    bvid: &'a str,
    title: &'a str,
    artist: &'a str,
    part_badge: Option<(u32, &'a str)>,
    play_count: Option<(u64, bool)>,
    duration_secs: u64,
    cover_url: &'a str,
    is_current: bool,
    show_index: bool,
    compact: bool,
    accent: Color,
    muted_fg: Color,
    hover: Color,
}

fn play_icon_btn(ui: &mut Ui<'_>) -> bool {
    ui.button(t!("common-play"))
        .primary()
        .small()
        .icon(IconName::Play)
        .icon_only()
        .tooltip(t!("common-play"))
        .clicked()
}

fn more_actions_btn(ui: &mut Ui<'_>) -> Response {
    ui.button(t!("common-more-actions"))
        .ghost()
        .small()
        .icon(IconName::More)
        .icon_only()
        .tooltip(t!("common-more-actions"))
        .response()
}

fn render_more_actions_menu(
    ui: &mut Ui<'_>,
    opts: ContextMenuOpts<'_>,
    out: &mut Option<CommonListAction>,
    add_queue_out: Option<&mut bool>,
) {
    if opts.include_add_queue
        && ui
            .menu_item(t!("common-add-queue"))
            .icon(IconName::Plus)
            .clicked()
        && let Some(flag) = add_queue_out
    {
        *flag = true;
    }
    if ui
        .menu_item(t!("common-add-playlist"))
        .icon(IconName::FolderPlus)
        .clicked()
    {
        *out = Some(CommonListAction::AddPlaylist(opts.idx));
    }
    if ui
        .menu_item(t!("now-playing-view-parts"))
        .icon(IconName::ListOrdered)
        .clicked()
    {
        *out = Some(CommonListAction::OpenParts(opts.bvid.to_string()));
    }
    if ui
        .menu_item(t!("video-copy-bv"))
        .icon(IconName::Copy)
        .clicked()
    {
        *out = Some(CommonListAction::CopyBv(opts.bvid.to_string()));
    }
    ui.menu_separator();
    let dl_lbl = if opts.is_downloading {
        t!("common-cancel")
    } else {
        t!("common-download")
    };
    let dl_icon = if opts.is_downloading {
        IconName::Close
    } else {
        IconName::Download
    };
    if ui.menu_item(&dl_lbl).icon(dl_icon).clicked() {
        *out = Some(CommonListAction::Download(opts.idx));
    }
}

struct ContextMenuOpts<'a> {
    idx: usize,
    bvid: &'a str,
    is_fav: bool,
    is_downloading: bool,
    include_add_queue: bool,
}

fn render_common_context_menu(
    ui: &mut Ui<'_>,
    opts: ContextMenuOpts<'_>,
    out: &mut Option<CommonListAction>,
    add_queue_out: Option<&mut bool>,
    extra: impl FnOnce(&mut Ui<'_>),
) {
    if ui
        .menu_item(t!("common-play"))
        .icon(IconName::Play)
        .clicked()
    {
        *out = Some(CommonListAction::PlayAt(opts.idx));
    }
    if opts.include_add_queue
        && ui
            .menu_item(t!("common-add-queue"))
            .icon(IconName::Plus)
            .clicked()
        && let Some(flag) = add_queue_out
    {
        *flag = true;
    }
    if ui
        .menu_item(t!("common-add-playlist"))
        .icon(IconName::FolderPlus)
        .clicked()
    {
        *out = Some(CommonListAction::AddPlaylist(opts.idx));
    }
    if opts.include_add_queue {
        ui.menu_separator();
    }
    let fav_lbl = if opts.is_fav {
        t!("common-unlike")
    } else {
        t!("common-like")
    };
    if ui.menu_item(&fav_lbl).icon(IconName::Heart).clicked() {
        *out = Some(CommonListAction::ToggleFav(opts.idx));
    }
    if ui
        .menu_item(t!("now-playing-view-parts"))
        .icon(IconName::ListOrdered)
        .clicked()
    {
        *out = Some(CommonListAction::OpenParts(opts.bvid.to_string()));
    }
    if ui
        .menu_item(t!("video-copy-bv"))
        .icon(IconName::Copy)
        .clicked()
    {
        *out = Some(CommonListAction::CopyBv(opts.bvid.to_string()));
    }
    let dl_lbl = if opts.is_downloading {
        t!("common-cancel")
    } else {
        t!("common-download")
    };
    let dl_icon = if opts.is_downloading {
        IconName::Close
    } else {
        IconName::Download
    };
    if ui.menu_item(&dl_lbl).icon(dl_icon).clicked() {
        *out = Some(CommonListAction::Download(opts.idx));
    }
    extra(ui);
}

fn render_media_row(
    state: &AppState,
    ui: &mut Ui<'_>,
    meta: &MediaRowMeta<'_>,
    out_common: &mut Option<CommonListAction>,
    trailing_btns: impl FnOnce(&mut Ui<'_>, &mut Option<CommonListAction>),
) -> Response {
    let accent = meta.accent;
    let muted_fg = meta.muted_fg;
    let hover = meta.hover;
    let (pb, px, py, cw, ch) = if meta.compact {
        (5, 8, 7, 52.0, 36.0)
    } else {
        (6, 10, 8, 68.0, 44.0)
    };
    // In a narrow pane the fixed columns (index, cover, duration, trailing buttons) would starve
    // the title column, so drop the secondary columns and tighten gaps.
    let tight = meta.compact && ui.available_width() < 340.0;

    let mut row_resp_out = None;
    ui.column().w_fill().pb(pb).children(|ui| {
        let (_, row_resp) = ui
            .row()
            .w_fill()
            .px(px)
            .py(py)
            .gap(if tight { 8 } else { 12 })
            .items_center()
            .rounded_lg()
            .bg_surface()
            .bordered()
            .when(meta.is_current, |c| c.ring(1.5, accent))
            .hover(|s| s.bg(hover))
            .children_with_response(|ui| {
                if meta.show_index && !tight {
                    let idx_txt = ui
                        .text(format_args!("{:02}", meta.idx + 1))
                        .w(24)
                        .tabular_nums(true);
                    if meta.compact {
                        idx_txt.text_sm().muted();
                    } else {
                        idx_txt.font_bold().text_color(if meta.idx < 3 {
                            accent
                        } else {
                            muted_fg
                        });
                    }
                }

                render_cover(state, ui, meta.cover_url, cw, ch);

                ui.column().w_fill().min_w(0).gap(2).children(|ui| {
                    ui.text(meta.title)
                        .font_medium()
                        .truncate()
                        .w_fill()
                        .when(meta.is_current, |txt| txt.text_color(accent));

                    ui.row()
                        .w_fill()
                        .min_w(0)
                        .gap(if meta.compact { 8 } else { 10 })
                        .items_center()
                        .text_sm()
                        .muted()
                        .children(|ui| {
                            ui.text(meta.artist).truncate();
                            if let Some((page, part)) = meta.part_badge {
                                ui.text(t!("track-row-part", page = page as i64, part = part))
                                    .truncate()
                                    .text_color(accent);
                            }
                            if !tight {
                                ui.text("·");
                                ui.text(meta.bvid).text_size(11).mono();
                                if let Some((plays, zh)) = meta.play_count
                                    && plays > 0
                                {
                                    ui.text("·");
                                    ui.text(play_count_msg(plays, zh));
                                }
                            }
                        });
                });

                if !tight {
                    ui.text(DisplayDuration(meta.duration_secs))
                        .text_sm()
                        .muted()
                        .tabular_nums(true);
                }

                ui.row()
                    .gap(4)
                    .items_center()
                    .children(|ui| trailing_btns(ui, out_common));
            });

        if row_resp.double_clicked() {
            *out_common = Some(CommonListAction::PlayAt(meta.idx));
        }
        row_resp_out = Some(row_resp);
    });
    row_resp_out.expect("row closure executes once")
}

/// Renders a virtualized list of Bilibili [`SearchItem`] rows (`ui.list`) with O(1) row keys
/// and zero per-frame list scans.
pub(super) fn render_search_item_list(
    state: &AppState,
    ui: &mut Ui<'_>,
    items: &[SearchItem],
    clean: bool,
    show_rank: bool,
    zh: bool,
) -> Option<SearchListAction> {
    let theme = ui.theme();
    let accent = theme.accent;
    let muted_fg = theme.muted_foreground;
    let hover = hover_bg(&theme);
    let current = state.current_track.as_ref();
    let current_bvid = current.map(|t| t.bvid.as_str()).unwrap_or("");
    let current_cid = current.map(|t| t.cid).unwrap_or(0);
    let scale = state.ui_scale();
    let mut action = None;

    ui.list(items.len())
        .row_height((68.0 * scale).round())
        .scrollbar_gutter()
        .fill()
        .row_key(|idx| (idx, &items[idx].bvid, items[idx].cid))
        .show(|ui, idx| {
            let item = &items[idx];
            let is_current = !current_bvid.is_empty()
                && current_bvid == item.bvid
                && (current_cid == 0 || item.cid == 0 || current_cid == item.cid);
            let is_fav = state.is_favorite(&item.bvid, 1, item.cid);
            let is_dl = state.is_downloading(&item.bvid, 1);
            let title_display = if clean { &item.title } else { &item.raw_title };
            let mut common_act: Option<CommonListAction> = None;
            let mut add_queue_clicked = false;

            let meta = MediaRowMeta {
                idx,
                bvid: &item.bvid,
                title: title_display,
                artist: &item.artist,
                part_badge: None,
                play_count: Some((item.play_count, zh)),
                duration_secs: item.duration_secs,
                cover_url: &item.cover_url,
                is_current,
                show_index: show_rank,
                compact: false,
                accent,
                muted_fg,
                hover,
            };

            let row_resp = render_media_row(state, ui, &meta, &mut common_act, |ui, common_act| {
                if play_icon_btn(ui) {
                    *common_act = Some(CommonListAction::PlayAt(idx));
                }
                if fav_icon_btn(ui, is_fav) {
                    *common_act = Some(CommonListAction::ToggleFav(idx));
                }
                let more = more_actions_btn(ui);
                ui.dropdown_menu(&more).align(Align::End).children(|ui| {
                    render_more_actions_menu(
                        ui,
                        ContextMenuOpts {
                            idx,
                            bvid: &item.bvid,
                            is_fav,
                            is_downloading: is_dl,
                            include_add_queue: true,
                        },
                        common_act,
                        Some(&mut add_queue_clicked),
                    );
                });
            });

            ui.context_menu(&row_resp).children(|ui| {
                render_common_context_menu(
                    ui,
                    ContextMenuOpts {
                        idx,
                        bvid: &item.bvid,
                        is_fav,
                        is_downloading: is_dl,
                        include_add_queue: true,
                    },
                    &mut common_act,
                    Some(&mut add_queue_clicked),
                    |_| {},
                );
            });

            if add_queue_clicked {
                action = Some(SearchListAction::AddQueue(idx));
            } else if let Some(c) = common_act {
                action = Some(SearchListAction::Common(c));
            }
        });

    action
}

/// Renders a virtualized list of [`Track`] rows (`ui.list`) with stable `row_key` and zero
/// per-row allocations.
/// Pass `fixed_height = None` to fill remaining page height, or `Some(px)` inside cards.
pub(super) fn render_track_list(
    state: &AppState,
    ui: &mut Ui<'_>,
    tracks: &[Track],
    clean: bool,
    ctx: &TrackListContext<'_>,
    fixed_height: Option<f32>,
) -> Option<TrackListAction> {
    let theme = ui.theme();
    let accent = theme.accent;
    let muted_fg = theme.muted_foreground;
    let hover = hover_bg(&theme);
    let active_track = state.current_track.as_ref();
    let active_q_idx = state.current_index;
    let scale = state.ui_scale();
    let mut action = None;

    let mut list = ui
        .list(tracks.len())
        .row_height((58.0 * scale).round())
        .scrollbar_gutter();
    list = match fixed_height {
        Some(h) => list.h(h),
        None => list.fill(),
    };

    list.row_key(|idx| (idx, &tracks[idx].bvid, tracks[idx].cid, tracks[idx].page))
        .show(|ui, idx| {
            let track = &tracks[idx];
            let is_current = match ctx {
                TrackListContext::Queue => active_q_idx == Some(idx),
                _ => active_track.is_some_and(|t| t.same_item(track)),
            };
            let is_fav = state.is_favorite(&track.bvid, track.page, track.cid);
            let is_dl = state.is_downloading(&track.bvid, track.page);
            let mut common_act: Option<CommonListAction> = None;
            let mut remove_act: Option<TrackListAction> = None;

            let meta = MediaRowMeta {
                idx,
                bvid: &track.bvid,
                title: track.display_title(clean),
                artist: &track.artist,
                part_badge: track.part_title.as_deref().map(|p| (track.page, p)),
                play_count: None,
                duration_secs: track.duration_secs,
                cover_url: &track.cover_url,
                is_current,
                show_index: true,
                compact: true,
                accent,
                muted_fg,
                hover,
            };

            let row_resp = render_media_row(state, ui, &meta, &mut common_act, |ui, common_act| {
                if play_icon_btn(ui) {
                    *common_act = Some(CommonListAction::PlayAt(idx));
                }
                if fav_icon_btn(ui, is_fav) {
                    *common_act = Some(CommonListAction::ToggleFav(idx));
                }
                match ctx {
                    TrackListContext::Queue => {
                        if ghost_icon_btn(ui, t!("common-remove"), IconName::Trash) {
                            remove_act = Some(TrackListAction::RemoveQueue(idx));
                        }
                    }
                    TrackListContext::Playlist(_) => {
                        if ghost_icon_btn(ui, t!("common-remove"), IconName::Trash) {
                            remove_act = Some(TrackListAction::RemovePlaylist(idx));
                        }
                    }
                    TrackListContext::General => {}
                }
                let more = more_actions_btn(ui);
                ui.dropdown_menu(&more).align(Align::End).children(|ui| {
                    render_more_actions_menu(
                        ui,
                        ContextMenuOpts {
                            idx,
                            bvid: &track.bvid,
                            is_fav,
                            is_downloading: is_dl,
                            include_add_queue: false,
                        },
                        common_act,
                        None,
                    );
                });
            });

            ui.context_menu(&row_resp).children(|ui| {
                render_common_context_menu(
                    ui,
                    ContextMenuOpts {
                        idx,
                        bvid: &track.bvid,
                        is_fav,
                        is_downloading: is_dl,
                        include_add_queue: false,
                    },
                    &mut common_act,
                    None,
                    |ui| {
                        if matches!(ctx, TrackListContext::Queue | TrackListContext::Playlist(_)) {
                            ui.menu_separator();
                            if ui
                                .menu_item(t!("common-remove"))
                                .icon(IconName::Trash)
                                .danger()
                                .clicked()
                            {
                                remove_act = Some(match ctx {
                                    TrackListContext::Queue => TrackListAction::RemoveQueue(idx),
                                    _ => TrackListAction::RemovePlaylist(idx),
                                });
                            }
                        }
                    },
                );
            });

            if let Some(r) = remove_act {
                action = Some(r);
            } else if let Some(c) = common_act {
                action = Some(TrackListAction::Common(c));
            }
        });

    action
}

impl BlmApp {
    pub(super) fn copy_bvid_toast(&mut self, ui: &mut Ui<'_>, bvid: &str) {
        ui.copy_text(bvid);
        self.state
            .set_toast(t!("common-copied", text = bvid).to_string());
    }

    pub(super) fn apply_search_list_action(
        &mut self,
        ui: &mut Ui<'_>,
        action: SearchListAction,
        items_for: impl FnOnce(&AppState) -> &[SearchItem],
    ) {
        match action {
            SearchListAction::Common(CommonListAction::PlayAt(idx)) => {
                let tracks: Vec<Track> = items_for(&self.state)
                    .iter()
                    .map(SearchItem::to_placeholder_track)
                    .collect();
                if idx < tracks.len() {
                    self.state.play_queue(tracks, idx);
                }
            }
            SearchListAction::Common(CommonListAction::OpenParts(bvid)) => {
                self.state.open_bvid_detail(&bvid)
            }
            SearchListAction::Common(CommonListAction::ToggleFav(idx)) => {
                if let Some(item) = items_for(&self.state).get(idx) {
                    self.state.toggle_favorite(item.to_placeholder_track());
                }
            }
            SearchListAction::AddQueue(idx) => {
                if let Some(item) = items_for(&self.state).get(idx) {
                    self.state.append_to_queue(item.to_placeholder_track());
                }
            }
            SearchListAction::Common(CommonListAction::Download(idx)) => {
                if let Some(item) = items_for(&self.state).get(idx) {
                    let track = item.to_placeholder_track();
                    if self.state.is_downloading(&track.bvid, track.page) {
                        self.state.cancel_download(&track.bvid, track.page);
                    } else {
                        self.state.download_track(track);
                    }
                }
            }
            SearchListAction::Common(CommonListAction::AddPlaylist(idx)) => {
                if let Some(track) = items_for(&self.state)
                    .get(idx)
                    .map(SearchItem::to_placeholder_track)
                {
                    self.open_add_to_playlist_dialog(ui, track);
                }
            }
            SearchListAction::Common(CommonListAction::CopyBv(bvid)) => {
                self.copy_bvid_toast(ui, &bvid);
            }
        }
    }

    pub(super) fn apply_track_list_action(
        &mut self,
        ui: &mut Ui<'_>,
        action: TrackListAction,
        ctx: &TrackListContext<'_>,
        tracks_for: impl FnOnce(&AppState) -> &[Track],
    ) {
        match action {
            TrackListAction::Common(CommonListAction::PlayAt(idx)) => match ctx {
                TrackListContext::Queue => self.state.play_queue_index(idx),
                _ => {
                    let tracks = tracks_for(&self.state).to_vec();
                    if idx < tracks.len() {
                        self.state.play_queue(tracks, idx);
                    }
                }
            },
            TrackListAction::Common(CommonListAction::ToggleFav(idx)) => {
                if let Some(track) = tracks_for(&self.state).get(idx).cloned() {
                    self.state.toggle_favorite(track);
                }
            }
            TrackListAction::Common(CommonListAction::Download(idx)) => {
                if let Some(track) = tracks_for(&self.state).get(idx).cloned() {
                    if self.state.is_downloading(&track.bvid, track.page) {
                        self.state.cancel_download(&track.bvid, track.page);
                    } else {
                        self.state.download_track(track);
                    }
                }
            }
            TrackListAction::RemoveQueue(idx) => self.state.remove_queue_index(idx),
            TrackListAction::RemovePlaylist(idx) => {
                if let TrackListContext::Playlist(pl_id) = ctx {
                    let pl_id: &str = pl_id;
                    let linked = self
                        .state
                        .persisted
                        .playlists
                        .iter()
                        .find(|p| p.id == pl_id)
                        .is_some_and(|p| p.linked_fav_id.is_some());
                    if linked {
                        let track = self
                            .state
                            .persisted
                            .playlists
                            .iter()
                            .find(|p| p.id == pl_id)
                            .and_then(|p| p.tracks.get(idx))
                            .cloned();
                        if let Some(track) = track {
                            // Removing from a linked playlist also deletes the video from the
                            // user's Bilibili favorite folder; confirm before doing that.
                            self.remove_linked_track_target =
                                Some((pl_id.to_string(), track.unique_key(), track.title));
                            ui.open_dialog("remove_linked_track");
                            return;
                        }
                    }
                    self.state.remove_track_from_playlist(pl_id, idx);
                }
            }
            TrackListAction::Common(CommonListAction::AddPlaylist(idx)) => {
                if let Some(track) = tracks_for(&self.state).get(idx).cloned() {
                    self.open_add_to_playlist_dialog(ui, track);
                }
            }
            TrackListAction::Common(CommonListAction::OpenParts(bvid)) => {
                self.state.open_bvid_detail(&bvid)
            }
            TrackListAction::Common(CommonListAction::CopyBv(bvid)) => {
                self.copy_bvid_toast(ui, &bvid);
            }
        }
    }
}
