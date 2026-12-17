//! Downloads page: lists persisted downloaded tracks with local playback, reveal-in-folder,
//! and delete actions.

use cpui::{IconName, Ui, t};
use std::sync::Arc;

use crate::models::DisplayDuration;
use crate::ui::BlmApp;
use crate::ui::widgets::{ghost_icon_btn, page_header, render_cover};

/// Zero-allocation byte formatter using binary units (B / KB / MB / GB) for CPUI `ui.text(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DisplaySize(pub u64);

impl std::fmt::Display for DisplaySize {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const KB: f64 = 1024.0;
        const MB: f64 = KB * 1024.0;
        const GB: f64 = MB * 1024.0;
        let b = self.0 as f64;
        if b >= GB {
            write!(f, "{:.2} GB", b / GB)
        } else if b >= MB {
            write!(f, "{:.1} MB", b / MB)
        } else if b >= KB {
            write!(f, "{:.0} KB", b / KB)
        } else {
            write!(f, "{} B", self.0)
        }
    }
}

impl BlmApp {
    pub(super) fn render_downloads_page(&mut self, ui: &mut Ui<'_>) {
        let records = Arc::clone(&self.state.persisted.downloads);
        let count = records.len();
        let clean = self.state.persisted.settings.clean_titles;
        let total_bytes: u64 = records.iter().map(|r| r.size_bytes).sum();
        if self.downloads_size_cache.0 != total_bytes {
            self.downloads_size_cache = (total_bytes, DisplaySize(total_bytes).to_string());
        }
        let size_label = self.downloads_size_cache.1.as_str();
        let scale = self.state.ui_scale();

        let mut play_all = false;
        let mut open_folder = false;
        let mut play_idx: Option<usize> = None;
        let mut reveal_key: Option<String> = None;
        let mut delete_key: Option<String> = None;

        ui.column().fill().gap(14).children(|ui| {
            page_header(
                ui,
                t!("downloads-title", count = count as i64),
                Some(t!("downloads-subtitle", size = size_label)),
                |ui| {
                    ui.row().gap(8).children(|ui| {
                        if count > 0
                            && ui
                                .button(t!("common-play-all"))
                                .primary()
                                .small()
                                .icon(IconName::Play)
                                .clicked()
                        {
                            play_all = true;
                        }
                        if ui
                            .button(t!("downloads-open-folder"))
                            .outline()
                            .small()
                            .icon(IconName::Folder)
                            .clicked()
                        {
                            open_folder = true;
                        }
                    });
                },
            );

            if count == 0 {
                ui.empty(t!("downloads-empty-title"))
                    .icon(IconName::Download)
                    .description(t!("downloads-empty"));
                return;
            }

            let theme = ui.theme();
            let accent = theme.accent;
            let hover = crate::ui::theme::hover_bg(&theme);

            let current_track = self.state.current_track.as_ref();
            ui.list(count)
                .row_height((68.0 * scale).round())
                .scrollbar_gutter()
                .fill()
                .row_key(|idx| (idx, &records[idx].key))
                .show(|ui, idx| {
                    let rec = &records[idx];
                    let is_current = current_track.is_some_and(|t| rec.matches_track(t));
                    let display_title = if clean { &rec.title } else { &rec.raw_title };

                    ui.column().w_fill().pb(6).children(|ui| {
                        let (_, row_resp) = ui
                            .row()
                            .w_fill()
                            .px(10)
                            .py(8)
                            .gap(12)
                            .items_center()
                            .rounded_lg()
                            .bg_surface()
                            .bordered()
                            .when(is_current, |c| c.ring(1.5, accent))
                            .hover(|s| s.bg(hover))
                            .children_with_response(|ui| {
                                render_cover(&self.state, ui, &rec.cover_url, 68.0, 44.0);

                                ui.column().w_fill().min_w(0).gap(2).children(|ui| {
                                    ui.text(display_title)
                                        .font_medium()
                                        .truncate()
                                        .w_fill()
                                        .when(is_current, |txt| txt.text_color(accent));

                                    ui.row()
                                        .w_fill()
                                        .min_w(0)
                                        .gap(10)
                                        .items_center()
                                        .text_sm()
                                        .muted()
                                        .children(|ui| {
                                            ui.text(&rec.artist).truncate();
                                            if let Some(part) = rec
                                                .part_title
                                                .as_deref()
                                                .filter(|p| !p.trim().is_empty())
                                            {
                                                ui.text("·");
                                                ui.text(part).truncate();
                                            }
                                            ui.text("·");
                                            ui.text(DisplaySize(rec.size_bytes)).tabular_nums(true);
                                            if !rec.quality_label.is_empty() {
                                                ui.text("·");
                                                ui.text(&rec.quality_label).text_color(accent);
                                            }
                                        });
                                });

                                ui.text(DisplayDuration(rec.duration_secs))
                                    .text_sm()
                                    .muted()
                                    .tabular_nums(true);

                                ui.row().gap(4).items_center().children(|ui| {
                                    if ui
                                        .button(t!("common-play"))
                                        .primary()
                                        .small()
                                        .icon(IconName::Play)
                                        .icon_only()
                                        .tooltip(t!("common-play"))
                                        .clicked()
                                    {
                                        play_idx = Some(idx);
                                    }
                                    if ghost_icon_btn(ui, t!("downloads-reveal"), IconName::Folder)
                                    {
                                        reveal_key = Some(rec.key.clone());
                                    }
                                    if ghost_icon_btn(ui, t!("common-delete"), IconName::Trash) {
                                        delete_key = Some(rec.key.clone());
                                    }
                                });
                            });

                        if row_resp.double_clicked() {
                            play_idx = Some(idx);
                        }
                    });
                });
        });

        if open_folder {
            self.state.open_downloads_dir();
        }
        if play_all {
            self.state.play_downloads(&records, 0);
        } else if let Some(idx) = play_idx {
            self.state.play_downloads(&records, idx);
        }
        if let Some(key) = reveal_key {
            self.state.reveal_download(&key);
        }
        if let Some(key) = delete_key
            && let Some(rec) = records.iter().find(|r| r.key == key)
        {
            let title = if clean { &rec.title } else { &rec.raw_title };
            self.delete_download_target = Some((key, title.clone()));
            ui.open_dialog("delete_download");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DisplaySize;

    #[test]
    fn formats_size_in_binary_units() {
        assert_eq!(DisplaySize(0).to_string(), "0 B");
        assert_eq!(DisplaySize(512).to_string(), "512 B");
        assert_eq!(DisplaySize(1536).to_string(), "2 KB");
        assert_eq!(DisplaySize(5 * 1024 * 1024).to_string(), "5.0 MB");
        assert_eq!(DisplaySize(3 * 1024 * 1024 * 1024).to_string(), "3.00 GB");
    }
}
