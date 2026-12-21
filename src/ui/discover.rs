//! Online browsing pages: Discover (Bilibili charts & feed), Search / BV lookup, and Video Detail.

use std::fmt::Write as _;

use cpui::{IconName, Ui, t};

use crate::models::{DiscoverSource, DisplayDuration, SearchItem, Track};
use crate::ui::widgets::{
    SearchListAction, StackBuf, TrackListAction, ghost_icon_btn, loading_spinner, render_cover_hd,
    render_search_item_list, render_track_list,
};
use crate::ui::{BlmApp, TrackListContext};

impl BlmApp {
    pub(super) fn render_discover_page(&mut self, ui: &mut Ui<'_>) {
        let mut source = self.state.discover_source;
        let (items_len, period_opt) = {
            let (slice, period) = self.state.active_discover_items();
            (slice.len(), period)
        };
        let (can_older_period, can_newer_period) = self.state.can_step_discover_period();
        let is_signed_in = self.state.user.is_some();
        let loading = self.state.discover_loading;
        let clean = self.state.persisted.settings.clean_titles;
        let accent = ui.theme().accent;

        let mut play_all = false;
        let mut refresh = false;
        let mut step_period: isize = 0;
        let mut open_period_picker = false;
        let mut next_source: Option<DiscoverSource> = None;
        let mut list_action: Option<SearchListAction> = None;
        let zh = self.applied_lang_code.starts_with("zh");

        ui.column().fill().gap(14).children(|ui| {
            ui.row()
                .w_fill()
                .gap(12)
                .items_center()
                .justify_between()
                .flex_wrap()
                .children(|ui| {
                    ui.column().w_fill().min_w(180).gap(3).children(|ui| {
                        ui.flow().gap(8).children(|ui| {
                            ui.icon(IconName::Flame).size(22).text_color(accent);
                            ui.heading(t!("discover-title"));
                            if let Some(ref p) = period_opt {
                                if can_older_period
                                    && ghost_icon_btn(
                                        ui,
                                        t!("discover-prev-period"),
                                        IconName::ChevronLeft,
                                    )
                                {
                                    step_period = 1;
                                }
                                let mut period_buf = StackBuf::<48>::new();
                                let _ = write!(
                                    period_buf,
                                    "{}",
                                    t!("discover-period-badge", period = p.period as i64)
                                );
                                if let Some((y, m, d)) = p.date_ymd() {
                                    let _ = write!(period_buf, " · {y}-{m:02}-{d:02}");
                                }
                                if ui
                                    .button(period_buf.as_str())
                                    .outline()
                                    .small()
                                    .icon_end(IconName::ChevronDown)
                                    .clicked()
                                {
                                    open_period_picker = true;
                                }
                                if can_newer_period
                                    && ghost_icon_btn(
                                        ui,
                                        t!("discover-next-period"),
                                        IconName::ChevronRight,
                                    )
                                {
                                    step_period = -1;
                                }
                            } else if source == DiscoverSource::MusicChannel && is_signed_in {
                                ui.badge(t!("discover-personalized-badge")).primary();
                            }
                        });
                        ui.text(t!("discover-subtitle"))
                            .text_sm()
                            .muted()
                            .truncate()
                            .w_fill();
                    });

                    ui.flow().gap(8).children(|ui| {
                        if items_len > 0
                            && ui
                                .button(t!("common-play-all"))
                                .primary()
                                .icon(IconName::Play)
                                .clicked()
                        {
                            play_all = true;
                        }
                        let refresh_label = if source == DiscoverSource::MusicChannel {
                            t!("discover-shuffle-feed")
                        } else {
                            t!("common-refresh")
                        };
                        if ui
                            .button(refresh_label)
                            .outline()
                            .icon(IconName::Refresh)
                            .loading(loading)
                            .clicked()
                        {
                            refresh = true;
                        }
                    });
                });

            // Native CPUI segmented source switcher
            if ui
                .segmented(&mut source)
                .small()
                .aria_label(t!("discover-title"))
                .children(|g| {
                    g.item(DiscoverSource::CenterHot, t!("discover-tab-center-hot"))
                        .icon(IconName::Award);
                    g.item(
                        DiscoverSource::CenterOriginal,
                        t!("discover-tab-center-orig"),
                    )
                    .icon(IconName::Music);
                    g.item(
                        DiscoverSource::MusicChannel,
                        t!("discover-tab-music-channel"),
                    )
                    .icon(IconName::Compass);
                    g.item(DiscoverSource::ZoneRanking, t!("discover-tab-zone"))
                        .icon(IconName::Flame);
                })
            {
                next_source = Some(source);
            }

            if loading && items_len == 0 {
                loading_spinner(ui, t!("discover-loading"));
            } else if items_len == 0 {
                ui.empty(t!("discover-empty-title"))
                    .icon(IconName::Compass)
                    .description(t!("discover-empty"))
                    .children(|ui| {
                        if ui
                            .button(t!("common-refresh"))
                            .outline()
                            .icon(IconName::Refresh)
                            .clicked()
                        {
                            refresh = true;
                        }
                    });
            } else {
                let show_rank = self.state.discover_source != DiscoverSource::MusicChannel;
                let (items_slice, _) = self.state.active_discover_items();
                list_action =
                    render_search_item_list(&self.state, ui, items_slice, clean, show_rank, zh);
            }
        });

        if let Some(src) = next_source {
            self.state.select_discover_source(src);
        }

        if step_period != 0 {
            self.state.step_discover_period(step_period);
        }
        if open_period_picker && let Some(p) = period_opt {
            let y = p.display_year();
            self.period_picker_year = (y > 0).then_some(y);
            self.period_picker_jump.clear();
            self.period_picker_err.clear();
            self.period_picker_open = true;
        }
        if play_all {
            let tracks: Vec<Track> = self
                .state
                .active_discover_items()
                .0
                .iter()
                .map(SearchItem::to_placeholder_track)
                .collect();
            self.state.play_queue(tracks, 0);
        }
        if refresh {
            self.state.refresh_discover();
        }
        if let Some(act) = list_action {
            self.apply_search_list_action(ui, act, |st| st.active_discover_items().0);
        }
    }

    pub(super) fn render_search_page(&mut self, ui: &mut Ui<'_>) {
        self.state.ensure_hot_words();
        let loading = self.state.search_loading;
        let page = self.state.search_page;
        let results_len = self.state.search_results.len();
        let clean = self.state.persisted.settings.clean_titles;
        let lang_zh = self.applied_lang_code.starts_with("zh");
        let hot_words: Vec<String> = self.state.hot_words.clone();
        let history: Vec<String> = self.state.persisted.settings.search_history.clone();

        let mut submit_now = false;
        let mut quick_tag: Option<String> = None;
        let mut history_pick: Option<String> = None;
        let mut clear_history = false;
        let mut play_page = false;
        let mut goto_page: Option<u32> = None;
        let mut retry_search = false;
        let mut list_action: Option<SearchListAction> = None;

        ui.column().fill().gap(14).children(|ui| {
            // Dedicated search bar (visible only on the Search tab; focuses on Ctrl+F)
            ui.row().w_fill().gap(10).items_center().children(|ui| {
                let search_resp = ui
                    .text_input(&mut self.state.search_input)
                    .aria_label(t!("nav-search"))
                    .placeholder(t!("topbar-search-placeholder"))
                    .icon(IconName::Search)
                    .clearable()
                    .w_fill()
                    .response();

                if self.focus_search_pending {
                    self.focus_search_pending = false;
                    ui.focus(&search_resp);
                }

                if search_resp.submitted() {
                    submit_now = true;
                }
                if ui
                    .button(t!("topbar-search-btn"))
                    .primary()
                    .icon(IconName::Search)
                    .loading(loading)
                    .disabled(loading)
                    .clicked()
                    && !loading
                {
                    submit_now = true;
                }
            });

            ui.row()
                .w_fill()
                .gap(12)
                .items_center()
                .justify_between()
                .children(|ui| {
                    ui.column().w_fill().min_w(0).gap(2).children(|ui| {
                        if self.state.search_query.is_empty() {
                            ui.heading(t!("search-title-empty")).truncate().w_fill();
                            ui.text(t!("search-subtitle-empty")).text_sm().muted();
                        } else {
                            ui.heading(t!(
                                "search-title-results",
                                query = self.state.search_query.as_str()
                            ))
                            .truncate()
                            .w_fill();
                            if !(loading && results_len == 0) {
                                ui.text(t!(
                                    "search-subtitle-results",
                                    page = page as i64,
                                    count = results_len as i64
                                ))
                                .text_sm()
                                .muted();
                            }
                        }
                    });

                    if results_len > 0
                        && ui
                            .button(t!("search-play-page"))
                            .primary()
                            .icon(IconName::Play)
                            .disabled(loading)
                            .clicked()
                    {
                        play_page = true;
                    }
                });

            if self.state.search_input.trim().is_empty() && !history.is_empty() {
                ui.flow().w_fill().gap(8).items_center().children(|ui| {
                    ui.text(t!("search-history-title")).text_sm().muted();
                    for (idx, term) in history.iter().take(8).enumerate() {
                        ui.key(("search_history", idx), |ui| {
                            if ui.button(term.as_str()).ghost().small().clicked() {
                                history_pick = Some(term.clone());
                            }
                        });
                    }
                    if ui
                        .button(t!("search-history-clear"))
                        .ghost()
                        .small()
                        .clicked()
                    {
                        clear_history = true;
                    }
                });
            }

            ui.flow().w_fill().gap(8).children(|ui| {
                ui.text(t!("search-quick-explore")).text_sm().muted();
                if hot_words.is_empty() {
                    let quick_queries: [&str; 7] = if lang_zh {
                        [
                            "周杰伦 Live",
                            "动漫 OST",
                            "VOCALOID 洛天依",
                            "翻唱 纯享",
                            "纯音乐 轻音乐",
                            "YOASOBI",
                            "Lo-Fi Chill",
                        ]
                    } else {
                        [
                            "Jay Chou Live",
                            "Anime OST",
                            "VOCALOID",
                            "Acoustic Cover",
                            "Instrumental",
                            "YOASOBI",
                            "Lo-Fi Chill",
                        ]
                    };
                    for (tag_msg, query) in [
                        t!("search-quick-tag-0"),
                        t!("search-quick-tag-1"),
                        t!("search-quick-tag-2"),
                        t!("search-quick-tag-3"),
                        t!("search-quick-tag-4"),
                        t!("search-quick-tag-5"),
                        t!("search-quick-tag-6"),
                    ]
                    .into_iter()
                    .zip(quick_queries)
                    {
                        if ui.button(&tag_msg).outline().small().clicked() {
                            quick_tag = Some(query.to_string());
                        }
                    }
                } else {
                    for word in hot_words.iter().take(8) {
                        if ui.button(word.as_str()).outline().small().clicked() {
                            quick_tag = Some(word.clone());
                        }
                    }
                }
            });

            if loading {
                loading_spinner(
                    ui,
                    t!("search-loading", query = self.state.search_query.as_str()),
                );
            } else if self.state.search_error.is_some() {
                ui.empty(t!("search-error-title"))
                    .icon(IconName::Search)
                    .description(t!("search-error-desc"));
                if let Some(err) = self.state.search_error.as_deref() {
                    ui.text(err).text_sm().muted();
                }
                if ui
                    .button(t!("common-retry"))
                    .outline()
                    .small()
                    .icon(IconName::Refresh)
                    .clicked()
                {
                    retry_search = true;
                }
            } else if results_len == 0 && self.state.search_query.is_empty() {
                ui.empty(t!("search-empty-title"))
                    .icon(IconName::Search)
                    .description(t!("search-empty"));
            } else if results_len == 0 {
                ui.empty(t!("search-no-results-title"))
                    .icon(IconName::Search)
                    .description(t!("search-no-results"));
            } else {
                list_action = render_search_item_list(
                    &self.state,
                    ui,
                    &self.state.search_results,
                    clean,
                    false,
                    self.applied_lang_code.starts_with("zh"),
                );

                ui.row().w_fill().pt(4).center().gap(12).children(|ui| {
                    if page > 1
                        && ui
                            .button(t!("search-prev-page"))
                            .outline()
                            .small()
                            .icon(IconName::ChevronLeft)
                            .clicked()
                    {
                        goto_page = Some(page - 1);
                    }
                    ui.badge(t!("search-page-badge", page = page as i64));
                    if ui
                        .button(t!("search-next-page"))
                        .outline()
                        .small()
                        .icon_end(IconName::ChevronRight)
                        .disabled(!self.state.search_has_more)
                        .clicked()
                    {
                        goto_page = Some(page + 1);
                    }
                });
            }
        });

        if submit_now {
            self.state.submit_search();
        }
        if let Some(tag) = quick_tag {
            self.state.search_input = tag;
            self.state.submit_search();
        }
        if let Some(term) = history_pick {
            self.state.search_input = term;
            self.state.submit_search();
        }
        if clear_history {
            self.state.persisted.settings.search_history.clear();
            self.state.save_persisted();
        }
        if play_page {
            let tracks: Vec<Track> = self
                .state
                .search_results
                .iter()
                .map(SearchItem::to_placeholder_track)
                .collect();
            self.state.play_queue(tracks, 0);
        }
        if let Some(next_page) = goto_page {
            let q = self.state.search_query.clone();
            self.state.run_search(q, next_page);
        }
        if retry_search {
            let q = self.state.search_query.clone();
            let page = self.state.search_page;
            self.state.run_search(q, page);
        }
        if let Some(act) = list_action {
            self.apply_search_list_action(ui, act, |st| &st.search_results);
        }
    }

    pub(super) fn render_video_detail_page(&mut self, ui: &mut Ui<'_>) {
        if self.state.video_loading {
            loading_spinner(ui, t!("video-loading"));
            return;
        }
        if self.state.video_error.is_some() {
            let mut retry_video = false;
            ui.empty(t!("video-error-title"))
                .icon(IconName::ListOrdered)
                .description(t!("video-error-desc"));
            if let Some(err) = self.state.video_error.as_deref() {
                ui.text(err).text_sm().muted();
            }
            if ui
                .button(t!("common-retry"))
                .outline()
                .small()
                .icon(IconName::Refresh)
                .clicked()
            {
                retry_video = true;
            }
            if retry_video && let Some(input) = self.state.video_retry_input.clone() {
                self.state.load_video_detail(input, None);
            }
            return;
        }

        let Some(ref detail) = self.state.selected_video else {
            ui.empty(t!("video-empty-title"))
                .icon(IconName::ListOrdered)
                .description(t!("video-empty"));
            return;
        };

        let clean = self.state.persisted.settings.clean_titles;
        let tracks_len = self.state.selected_video_tracks.len();
        let mut dur_buf = StackBuf::<24>::new();
        let _ = write!(dur_buf, "{}", DisplayDuration(detail.duration_secs));

        let mut play_all = false;
        let mut queue_all = false;
        let mut copied_bv = false;
        let mut list_action: Option<TrackListAction> = None;

        ui.column().fill().gap(14).children(|ui| {
            ui.card().children(|ui| {
                ui.row()
                    .w_fill()
                    .gap(18)
                    .items_center()
                    .flex_wrap()
                    .children(|ui| {
                        render_cover_hd(&self.state, ui, &detail.cover_url, 192.0, 128.0);
                        ui.column().w_fill().min_w(240).gap(8).children(|ui| {
                            ui.text(&detail.title)
                                .text_size(20)
                                .font_bold()
                                .w_fill()
                                .line_clamp(2);
                            ui.flow().w_fill().min_w(0).gap(10).children(|ui| {
                                ui.badge(t!("video-artist-badge", artist = detail.artist.as_str()));
                                ui.badge(&detail.bvid).primary();
                                ui.badge(t!(
                                    "video-pages-badge",
                                    count = detail.pages.len() as i64
                                ));
                                ui.text(t!("video-duration-label", duration = dur_buf.as_str()))
                                    .text_sm()
                                    .muted();
                            });
                            if !detail.desc.trim().is_empty() {
                                ui.text(detail.desc.trim())
                                    .text_sm()
                                    .muted()
                                    .line_clamp(2)
                                    .w_fill();
                            }
                            ui.flow().w_fill().gap(8).children(|ui| {
                                if ui
                                    .button(t!("common-play-all"))
                                    .primary()
                                    .icon(IconName::Play)
                                    .clicked()
                                {
                                    play_all = true;
                                }
                                if ui
                                    .button(t!("video-queue-all"))
                                    .outline()
                                    .icon(IconName::PlusCircle)
                                    .clicked()
                                {
                                    queue_all = true;
                                }
                                if ui
                                    .button(t!("video-copy-bv"))
                                    .ghost()
                                    .icon(IconName::Copy)
                                    .clicked()
                                {
                                    copied_bv = true;
                                }
                            });
                        });
                    });
            });

            ui.heading(t!("video-parts-heading", count = tracks_len as i64));
            list_action = render_track_list(
                &self.state,
                ui,
                &self.state.selected_video_tracks,
                clean,
                &TrackListContext::General,
                None,
            );
        });

        if play_all {
            let tracks = self.state.selected_video_tracks.clone();
            self.state.play_queue(tracks, 0);
        }
        if queue_all {
            let tracks = self.state.selected_video_tracks.clone();
            let added = self.state.append_many_to_queue(&tracks);
            if added == 0 {
                self.state
                    .set_toast(t!("toast-already-in-queue").to_string());
            } else {
                self.state
                    .set_toast(t!("toast-queued-parts", count = added as i64).to_string());
            }
        }
        if copied_bv && let Some(bvid) = self.state.selected_video.as_ref().map(|d| d.bvid.clone())
        {
            self.copy_bvid_toast(ui, &bvid);
        }
        if let Some(act) = list_action {
            self.apply_track_list_action(ui, act, &TrackListContext::General, |st| {
                &st.selected_video_tracks
            });
        }
    }
}
