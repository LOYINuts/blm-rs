//! Equalizer & Settings pages — native CPUI `ui.card()`, `ui.segmented()`, `ui.combobox()`,
//! `ui.number_input()`, `ui.kbd(ui.key_for(...))`, built-in `IconName` headers, and cached
//! font options.

use cpui::{ButtonVariant, FileDialog, IconName, Ui, t};
use std::fmt::Write as _;

use crate::audio::eq::{EQ_BANDS, EQ_LABELS, EqConfig};
use crate::i18n::{audio_quality_msg, available_languages, eq_preset_msg, theme_preset_msg};
use crate::models::{AudioQuality, CloseAction, ThemePreset};
use crate::state::UpdateCheck;
use crate::ui::BlmApp;
use crate::ui::actions::{
    SETTINGS_ACTIONS, action_label, action_shortcuts, build_keymap, default_shortcuts,
    with_action_shortcuts,
};
use crate::ui::widgets::StackBuf;

impl BlmApp {
    pub(super) fn render_equalizer_page(&mut self, ui: &mut Ui<'_>) {
        let mut eq = self.state.persisted.settings.eq.clone();
        let mut changed = false;
        let theme = ui.theme();
        let accent = theme.accent;
        let muted_fg = theme.muted_foreground;

        ui.row().w_fill().justify_center().children(|ui| {
            ui.column().w_fill().max_w(760).gap(16).children(|ui| {
                ui.row()
                    .w_fill()
                    .gap(8)
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .children(|ui| {
                        ui.column().w_fill().min_w(180).gap(2).children(|ui| {
                            ui.heading(t!("eq-title")).truncate().w_fill();
                            ui.text(t!("eq-subtitle"))
                                .text_sm()
                                .muted()
                                .truncate()
                                .w_fill();
                        });

                        ui.row().gap(10).items_center().children(|ui| {
                            if ui.switch(&mut eq.enabled, t!("eq-enable")).changed() {
                                changed = true;
                            }
                            if ui
                                .button(t!("eq-reset"))
                                .outline()
                                .small()
                                .icon(IconName::RotateCcw)
                                .clicked()
                            {
                                eq.gains_db = [0.0; EQ_BANDS];
                                changed = true;
                            }
                        });
                    });

                ui.card().children(|ui| {
                    ui.text(t!("eq-presets-title")).font_semibold();
                    ui.flow().w_fill().gap(8).children(|ui| {
                        for (idx, preset_gains) in EqConfig::presets().iter().enumerate() {
                            let is_match = eq
                                .gains_db
                                .iter()
                                .zip(preset_gains.iter())
                                .all(|(a, b)| (a - b).abs() < 0.05);
                            if ui
                                .button(eq_preset_msg(idx))
                                .variant(if is_match && eq.enabled {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Outline
                                })
                                .small()
                                .clicked()
                            {
                                eq.gains_db = *preset_gains;
                                eq.enabled = true;
                                changed = true;
                            }
                        }
                    });
                });

                ui.card().children(|ui| {
                    ui.text(t!("eq-bands-title")).font_semibold();
                    for i in 0..EQ_BANDS {
                        ui.key(("eq_band", i), |ui| {
                            ui.row().w_fill().items_center().gap(12).children(|ui| {
                                ui.text(EQ_LABELS[i]).w(54).mono().text_sm().muted();
                                let mut g = eq.gains_db[i];
                                if ui
                                    .slider(&mut g, -12.0..=12.0)
                                    .step(0.5)
                                    .aria_label(t!("aria-eq-band", band = EQ_LABELS[i]))
                                    .w_fill()
                                    .changed()
                                {
                                    eq.gains_db[i] = g;
                                    eq.enabled = true;
                                    changed = true;
                                }
                                let gain = eq.gains_db[i];
                                let sign = if gain > 0.05 { "+" } else { "" };
                                let mut gain_buf = StackBuf::<24>::new();
                                let _ = write!(gain_buf, "{sign}{gain:.1}");
                                ui.text(t!("eq-band-value", value = gain_buf.as_str()))
                                    .w(68)
                                    .mono()
                                    .text_sm()
                                    .tabular_nums(true)
                                    .text_color(if eq.gains_db[i].abs() > 0.05 && eq.enabled {
                                        accent
                                    } else {
                                        muted_fg
                                    });
                            });
                        });
                    }
                });
            });
        });

        if changed {
            self.state.persisted.settings.eq = eq;
            self.state.apply_eq();
        }
    }

    fn ensure_settings_caches(&mut self) {
        if self.lang_options_pref.as_ref() != Some(&self.applied_language)
            || self.lang_options_cache.is_empty()
        {
            self.lang_options_cache = available_languages();
            self.lang_options_pref = Some(self.applied_language.clone());
        }
        let cache_bytes = self.state.covers.disk_cache_bytes();
        if self.disk_cache_mb_cached.0 != cache_bytes {
            let mb = cache_bytes as f64 / (1024.0 * 1024.0);
            self.disk_cache_mb_cached = (cache_bytes, format!("{mb:.1}"));
        }
        if self.downloads_dir_cache.0 != self.state.persisted.settings.download_dir {
            self.downloads_dir_cache = (
                self.state.persisted.settings.download_dir.clone(),
                self.state.downloads_dir().display().to_string(),
            );
        }

        let selected_font = self
            .state
            .persisted
            .settings
            .font_family
            .as_deref()
            .unwrap_or("");
        if self.font_combo_selected != selected_font {
            self.font_combo_selected.clear();
            self.font_combo_selected.push_str(selected_font);
        }
        let fonts_len = self.state.system_fonts.len();
        let lang_code = self.applied_lang_code;
        let cache_valid = self.font_combo_sig.as_ref().is_some_and(|(n, tag, sel)| {
            *n == fonts_len && *tag == lang_code && sel == selected_font
        });
        if cache_valid {
            return;
        }
        let selected_in_sys =
            selected_font.is_empty() || self.state.system_fonts.iter().any(|f| f == selected_font);
        let default_label = t!("settings-font-system-default").to_string();
        let mut opts = Vec::with_capacity(fonts_len + 2);
        opts.push((String::new(), default_label));
        for f in &self.state.system_fonts {
            opts.push((f.clone(), f.clone()));
        }
        if !selected_in_sys {
            let display = std::path::Path::new(selected_font)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(selected_font)
                .to_string();
            opts.push((selected_font.to_string(), display));
        }
        self.font_combo_options = opts;
        self.font_combo_sig = Some((fonts_len, lang_code, selected_font.to_string()));
    }

    pub(super) fn render_settings_page(&mut self, ui: &mut Ui<'_>) {
        self.state.ensure_system_fonts_loaded();
        self.ensure_settings_caches();

        let accent = ui.theme().accent;
        let wide = ui.available_width() >= 900.0;

        ui.row().w_fill().justify_center().children(|ui| {
            ui.column()
                .w_fill()
                .max_w(if wide { 1120.0 } else { 740.0 })
                .gap(16)
                .children(|ui| {
                    ui.heading(t!("settings-title"));

                    if wide {
                        ui.row().w_fill().gap(16).items_start().children(|ui| {
                            ui.column().w_fill().gap(16).children(|ui| {
                                self.render_settings_language_card(ui);
                            });
                            ui.column().w_fill().gap(16).children(|ui| {
                                self.render_settings_storage_card(ui);
                            });
                        });
                    } else {
                        self.render_settings_language_card(ui);
                        self.render_settings_storage_card(ui);
                    }

                    // Keyboard Shortcuts Card: per-action recording with native `ui.kbd` caps
                    ui.card().gap(10).children(|ui| {
                        let stored = self.state.persisted.settings.keymap_overrides.clone();
                        let mut next_overrides: Option<String> = None;
                        let mut start_capture = None;

                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                ui.row().items_center().gap(6).children(|ui| {
                                    ui.icon(IconName::Keyboard).size(16).text_color(accent);
                                    ui.text(t!("settings-shortcuts-title")).font_semibold();
                                });
                                if !stored.trim().is_empty()
                                    && ui
                                        .button(t!("settings-shortcuts-reset"))
                                        .ghost()
                                        .small()
                                        .icon(IconName::RotateCcw)
                                        .clicked()
                                {
                                    next_overrides = Some(String::new());
                                }
                            });

                        ui.grid(480).w_fill().gap(8).children(|ui| {
                            for &action in SETTINGS_ACTIONS {
                                let keys = action_shortcuts(&stored, action);
                                let defaults = default_shortcuts(action);
                                let modified = keys != defaults;
                                let capturing = self.shortcut_capture == Some(action);
                                let conflict = self
                                    .shortcut_conflict
                                    .filter(|conflict| conflict.action == action);
                                ui.key(action as usize, |ui| {
                                    ui.column().w_fill().min_w(0).gap(4).children(|ui| {
                                        ui.row()
                                            .w_fill()
                                            .min_w(0)
                                            .gap(8)
                                            .items_center()
                                            .justify_between()
                                            .px(8)
                                            .py(4)
                                            .rounded_md()
                                            .bg_muted()
                                            .children(|ui| {
                                                ui.text(action_label(action))
                                                    .text_sm()
                                                    .muted()
                                                    .truncate();
                                                if capturing {
                                                    ui.text(t!("settings-shortcuts-capturing"))
                                                        .text_sm()
                                                        .text_color(accent)
                                                        .truncate();
                                                } else {
                                                    ui.row().items_center().gap(6).children(|ui| {
                                                        if keys.is_empty() {
                                                            ui.text(t!(
                                                                "settings-shortcuts-unbound"
                                                            ))
                                                            .text_sm()
                                                            .muted();
                                                        } else {
                                                            for sc in &keys {
                                                                ui.kbd(*sc);
                                                            }
                                                        }
                                                        if ui
                                                            .button(t!("settings-shortcuts-edit"))
                                                            .outline()
                                                            .small()
                                                            .clicked()
                                                        {
                                                            start_capture = Some(action);
                                                        }
                                                        if !keys.is_empty()
                                                            && ui
                                                                .button(t!(
                                                                    "settings-shortcuts-disable"
                                                                ))
                                                                .ghost()
                                                                .small()
                                                                .clicked()
                                                        {
                                                            next_overrides =
                                                                Some(with_action_shortcuts(
                                                                    &stored,
                                                                    action,
                                                                    &[],
                                                                ));
                                                        }
                                                        if modified
                                                            && ui
                                                                .button(t!(
                                                                    "settings-shortcuts-restore"
                                                                ))
                                                                .ghost()
                                                                .small()
                                                                .clicked()
                                                        {
                                                            next_overrides =
                                                                Some(with_action_shortcuts(
                                                                    &stored, action, &defaults,
                                                                ));
                                                        }
                                                    });
                                                }
                                            });
                                        if let Some(conflict) = conflict {
                                            let key_text = conflict.shortcut.to_string();
                                            let other_text =
                                                action_label(conflict.owner).to_string();
                                            ui.row().items_center().gap(6).children(|ui| {
                                                ui.icon(IconName::Warning)
                                                    .size(12)
                                                    .text_color(accent);
                                                ui.text(
                                                    t!(
                                                        "settings-shortcuts-conflict",
                                                        key = key_text.as_str(),
                                                        other = other_text.as_str()
                                                    )
                                                    .to_string(),
                                                )
                                                .text_sm()
                                                .muted();
                                            });
                                        }
                                    });
                                });
                            }
                        });

                        if let Some(value) = next_overrides {
                            self.shortcut_capture = None;
                            self.shortcut_conflict = None;
                            if self.state.persisted.settings.keymap_overrides != value {
                                self.state.persisted.settings.keymap_overrides = value;
                                self.state.save_persisted();
                            }
                            ui.set_keymap(build_keymap(
                                &self.state.persisted.settings.keymap_overrides,
                            ));
                        } else if let Some(action) = start_capture {
                            self.shortcut_capture = Some(action);
                            self.shortcut_conflict = None;
                        }
                    });

                    // About Card
                    ui.card().gap(4).children(|ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            ui.icon(IconName::Info).size(16).text_color(accent);
                            ui.text(t!("settings-about-title")).font_semibold();
                        });
                        ui.text(t!("settings-about-desc")).text_sm().muted();
                        ui.text(t!("settings-about-copyright")).text_sm().muted();
                        ui.text(t!("settings-about-license")).text_sm().muted();
                        ui.text(t!("settings-about-disclaimer")).text_sm().muted();
                        ui.separator();
                        ui.row().w_fill().items_center().gap(8).children(|ui| {
                            ui.text(t!(
                                "settings-about-version",
                                version = env!("CARGO_PKG_VERSION")
                            ))
                            .text_sm()
                            .muted();
                            let checking = matches!(self.state.update_check, UpdateCheck::Checking);
                            if ui
                                .button(t!("settings-about-check-update"))
                                .outline()
                                .small()
                                .icon(IconName::Refresh)
                                .loading(checking)
                                .disabled(checking)
                                .clicked()
                            {
                                self.state.check_for_updates();
                            }
                            match self.state.update_check.clone() {
                                UpdateCheck::Idle => {}
                                UpdateCheck::Checking => {
                                    ui.text(t!("settings-update-checking")).text_sm().muted();
                                }
                                UpdateCheck::UpToDate => {
                                    ui.text(t!("settings-update-latest")).text_sm().muted();
                                }
                                UpdateCheck::Available { version, url } => {
                                    ui.text(t!(
                                        "settings-update-available",
                                        version = version.as_str()
                                    ))
                                    .text_sm();
                                    if ui.button(t!("settings-update-open")).small().clicked() {
                                        self.state.open_external_url(url);
                                    }
                                }
                                UpdateCheck::Failed(err) => {
                                    ui.text(t!("settings-update-failed", err = err.as_str()))
                                        .text_sm()
                                        .muted();
                                }
                            }
                        });
                        ui.flow().gap(8).children(|ui| {
                            if ui
                                .button(t!("settings-about-source-btn"))
                                .outline()
                                .small()
                                .icon(IconName::Link)
                                .clicked()
                            {
                                self.state
                                    .open_external_url("https://github.com/LOYINuts/blm-rs");
                            }
                            if ui
                                .button(t!("settings-about-license-btn"))
                                .ghost()
                                .small()
                                .icon(IconName::Info)
                                .clicked()
                            {
                                self.state.open_external_url(
                                    "https://github.com/LOYINuts/blm-rs/blob/main/LICENSE",
                                );
                            }
                        });
                    });
                });
        });
    }

    fn render_settings_language_card(&mut self, ui: &mut Ui<'_>) {
        let accent = ui.theme().accent;
        let mut new_lang: Option<crate::i18n::AppLanguage> = None;

        // Language & Appearance Card
        ui.card().children(|ui| {
            ui.row().items_center().gap(6).children(|ui| {
                ui.icon(IconName::Globe).size(16).text_color(accent);
                ui.text(t!("settings-language-title")).font_semibold();
            });
            let cur_lang = self.state.persisted.settings.language.normalize();
            ui.flow().w_fill().gap(8).children(|ui| {
                for (pref, label) in &self.lang_options_cache {
                    ui.key(std::mem::discriminant(pref), |ui| {
                        if ui
                            .button(label.as_str())
                            .variant(if *pref == cur_lang {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Outline
                            })
                            .small()
                            .clicked()
                        {
                            new_lang = Some(pref.clone());
                        }
                    });
                }
            });
            if let Some(pref) = new_lang.take() {
                self.state.persisted.settings.language = pref;
                self.state.save_persisted();
            }

            ui.separator();

            ui.row().items_center().gap(6).children(|ui| {
                ui.icon(IconName::Palette).size(16).text_color(accent);
                ui.text(t!("settings-appearance-title")).font_semibold();
            });
            let mut dark = self.state.persisted.settings.dark_mode;
            if ui.switch(&mut dark, t!("settings-dark-mode")).changed() {
                self.state.persisted.settings.dark_mode = dark;
                self.state.save_persisted();
            }

            ui.text(t!("settings-theme-subtitle")).text_sm().muted();
            let cur_preset = self.state.persisted.settings.theme_preset;
            ui.flow().w_fill().gap(8).children(|ui| {
                for &preset in ThemePreset::all() {
                    if ui
                        .button(theme_preset_msg(preset))
                        .variant(if preset == cur_preset {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Outline
                        })
                        .small()
                        .clicked()
                    {
                        self.state.persisted.settings.theme_preset = preset;
                        self.state.save_persisted();
                    }
                }
            });

            ui.separator();

            ui.flow().w_fill().items_center().gap(10).children(|ui| {
                ui.text(t!("settings-font-size-title"))
                    .text_sm()
                    .font_medium()
                    .w(84);
                let mut font_px = (self.state.persisted.settings.text_scale * 14.0)
                    .round()
                    .clamp(11.0, 22.0) as i32;
                if ui
                    .number_input(&mut font_px, 11..=22)
                    .step(1)
                    .aria_label(t!("settings-font-size-title"))
                    .w(120)
                    .changed()
                {
                    self.state.persisted.settings.text_scale = (font_px as f32) / 14.0;
                    self.state.save_persisted();
                }
                ui.text(t!("settings-font-size-unit")).text_sm().muted();
            });

            ui.flow().w_fill().items_center().gap(10).children(|ui| {
                ui.text(t!("settings-font-family-title"))
                    .text_sm()
                    .font_medium()
                    .w(84);
                if ui
                    .combobox(&mut self.font_combo_selected, &self.font_combo_options)
                    .aria_label(t!("settings-font-family-title"))
                    .w(260)
                    .changed()
                {
                    if self.font_combo_selected.is_empty() {
                        self.resolved_font = None;
                        self.state.persisted.settings.font_family = None;
                        self.state.save_persisted();
                        self.state
                            .set_toast(t!("settings-font-saved-toast").to_string());
                    } else if let Some(spec) =
                        crate::ui::theme::parse_font_spec(&self.font_combo_selected)
                        && spec.check().is_ok()
                    {
                        self.resolved_font = Some(spec);
                        self.state.persisted.settings.font_family =
                            Some(self.font_combo_selected.clone());
                        self.state.save_persisted();
                        self.state
                            .set_toast(t!("settings-font-saved-toast").to_string());
                    } else {
                        self.state
                            .set_toast(t!("settings-font-invalid-toast").to_string());
                    }
                }
                if ui
                    .button(t!("settings-font-browse-btn"))
                    .ghost()
                    .small()
                    .icon(IconName::FileFont)
                    .clicked()
                {
                    ui.show_file_dialog(
                        "pick_font_file",
                        FileDialog::open_file()
                            .title(t!("settings-font-dialog-title").to_string())
                            .filter(
                                t!("settings-font-filter").to_string(),
                                &["ttf", "otf", "ttc"],
                            ),
                    );
                }
            });

            ui.separator();

            if self.tray.is_some() {
                ui.text(t!("settings-close-action-title"))
                    .text_sm()
                    .font_medium();
                let mut close_action = self.state.persisted.settings.close_action;
                if ui
                    .segmented(&mut close_action)
                    .small()
                    .aria_label(t!("settings-close-action-title"))
                    .children(|g| {
                        g.item(CloseAction::Ask, t!("settings-close-action-ask"));
                        g.item(
                            CloseAction::MinimizeToTray,
                            t!("settings-close-action-tray"),
                        );
                        g.item(CloseAction::Quit, t!("settings-close-action-quit"));
                    })
                {
                    self.state.persisted.settings.close_action = close_action;
                    self.state.save_persisted();
                }
            }

            let mut clean = self.state.persisted.settings.clean_titles;
            if ui.switch(&mut clean, t!("settings-clean-titles")).changed() {
                self.state.persisted.settings.clean_titles = clean;
                self.state.save_persisted();
            }

            let mut lyrics_on = self.state.persisted.settings.lyrics_enabled;
            if ui
                .switch(&mut lyrics_on, t!("settings-lyrics-enabled"))
                .changed()
            {
                self.state.set_lyrics_enabled(lyrics_on);
            }
        });
    }

    fn render_settings_storage_card(&mut self, ui: &mut Ui<'_>) {
        let accent = ui.theme().accent;
        let has_custom_dl = self
            .state
            .persisted
            .settings
            .download_dir
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());

        // Audio Quality, Cache & Downloads Card
        ui.card().children(|ui| {
            ui.row().items_center().gap(6).children(|ui| {
                ui.icon(IconName::HardDrive).size(16).text_color(accent);
                ui.text(t!("settings-storage-title")).font_semibold();
            });

            ui.text(t!("settings-quality-title"))
                .text_sm()
                .font_medium();
            let mut quality = self.state.persisted.settings.audio_quality;
            if ui
                .segmented(&mut quality)
                .small()
                .aria_label(t!("settings-quality-title"))
                .children(|g| {
                    for &q in AudioQuality::all() {
                        g.item(q, audio_quality_msg(q));
                    }
                })
            {
                self.state.persisted.settings.audio_quality = quality;
                self.state.save_persisted();
            }

            ui.separator();

            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .children(|ui| {
                    ui.text(t!("settings-accel-cache-title"))
                        .text_sm()
                        .font_medium();
                    ui.text(t!(
                        "settings-cache-usage-unbounded",
                        used = self.disk_cache_mb_cached.1.as_str()
                    ))
                    .text_sm()
                    .muted();
                });
            let (_, data_dir_resp) = ui.row().w_fill().min_w(0).children_with_response(|ui| {
                ui.text(t!(
                    "settings-data-file-label",
                    path = self.data_dir_cached.as_str()
                ))
                .text_size(12)
                .mono()
                .muted()
                .w_fill()
                .truncate();
            });
            ui.tooltip(&data_dir_resp, &self.data_dir_cached);

            ui.flow().gap(8).children(|ui| {
                if ui
                    .button(t!("settings-open-data-dir"))
                    .outline()
                    .small()
                    .icon(IconName::FolderOpen)
                    .clicked()
                {
                    self.state.open_data_dir();
                }
                if ui
                    .button(t!("settings-clear-cache"))
                    .outline()
                    .small()
                    .icon(IconName::Trash)
                    .loading(self.state.cache_clearing)
                    .disabled(self.state.cache_clearing)
                    .clicked()
                {
                    self.state.clear_cache_async();
                }
            });

            ui.separator();

            ui.text(t!("settings-download-dir-title"))
                .text_sm()
                .font_medium();
            let (_, dl_dir_resp) = ui.row().w_fill().min_w(0).children_with_response(|ui| {
                ui.text(t!(
                    "settings-download-dir-label",
                    path = self.downloads_dir_cache.1.as_str()
                ))
                .text_size(12)
                .mono()
                .muted()
                .w_fill()
                .truncate();
            });
            ui.tooltip(&dl_dir_resp, &self.downloads_dir_cache.1);
            ui.flow().gap(8).children(|ui| {
                if ui
                    .button(t!("settings-download-dir-choose"))
                    .outline()
                    .small()
                    .icon(IconName::Folder)
                    .clicked()
                {
                    ui.show_file_dialog(
                        "pick_download_dir",
                        FileDialog::open_folder()
                            .title(t!("settings-download-dialog-title").to_string()),
                    );
                }
                if has_custom_dl
                    && ui
                        .button(t!("settings-download-dir-reset"))
                        .ghost()
                        .small()
                        .icon(IconName::RotateCcw)
                        .clicked()
                {
                    self.state.persisted.settings.download_dir = None;
                    self.state.save_persisted();
                }
                if ui
                    .button(t!("settings-download-dir-open"))
                    .outline()
                    .small()
                    .icon(IconName::FolderOpen)
                    .clicked()
                {
                    self.state.open_downloads_dir();
                }
            });
        });
    }
}
