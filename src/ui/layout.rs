//! Barre, area centrale e zona di trascinamento.
use super::*;

impl CompressorApp {
    pub(super) fn toolbar(&mut self, ctx: &egui::Context, blocked: bool) {
        let t = i18n::get(self.settings.language);
        egui::TopBottomPanel::top("toolbar")
            .frame(theme::panel_frame())
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    theme::logo(ui, &self.logo, 42.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("marzianetto").size(21.0).strong());
                        ui.label(
                            RichText::new(env!("CARGO_PKG_VERSION"))
                                .small()
                                .color(theme::MUTED),
                        );
                    });
                    ui.add_space(16.0);
                    if ui
                        .add_enabled(
                            !blocked,
                            egui::Button::new(t.add_images).min_size(Vec2::new(112.0, 40.0)),
                        )
                        .clicked()
                    {
                        self.choose(false);
                    }
                    if ui
                        .add_enabled(
                            !blocked,
                            egui::Button::new(t.add_folder).min_size(Vec2::new(112.0, 40.0)),
                        )
                        .clicked()
                    {
                        self.choose(true);
                    }
                    if ui
                        .add_enabled(
                            !blocked,
                            egui::Button::new(t.from_web).min_size(Vec2::new(104.0, 40.0)),
                        )
                        .clicked()
                    {
                        self.web.open = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                !blocked,
                                egui::Button::new(t.app_menu).min_size(Vec2::new(124.0, 40.0)),
                            )
                            .clicked()
                        {
                            self.show_preferences = true;
                        }
                        if ui
                            .add_enabled(
                                !blocked && !self.rows.is_empty(),
                                egui::Button::new(t.clear_list).min_size(Vec2::new(104.0, 40.0)),
                            )
                            .clicked()
                        {
                            self.rows.clear();
                            self.last_selected = None;
                            self.summary = None;
                        }
                        if !self.messages.is_empty()
                            && ui
                                .button(
                                    RichText::new(format!(
                                        "{} ({})",
                                        t.messages_btn,
                                        self.messages.len()
                                    ))
                                    .color(theme::WARNING),
                                )
                                .clicked()
                        {
                            self.show_messages = true;
                        }
                    });
                });
            });
    }

    pub(super) fn status_bar(&mut self, ctx: &egui::Context, blocked: bool) {
        if self.work_rx.is_some() {
            return;
        }
        let t = i18n::get(self.settings.language);
        egui::TopBottomPanel::bottom("status")
            .frame(theme::panel_frame())
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let replaced = self.rows.iter().any(|row| row.replaced);
                    let valid = self.settings.validate().is_ok();
                    let selected_count = self.selected_indices().len();
                    let targets = self.target_indices();
                    let can_run = !blocked && !targets.is_empty() && !replaced && valid;
                    let run_shortcut = can_run
                        && !self.dialog_open()
                        && !ctx.wants_keyboard_input()
                        && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
                    let action_label = self.settings.action_label(self.settings.language);
                    // Con un filtro attivo il numero chiarisce quante immagini
                    // verranno davvero elaborate.
                    let label = if targets.len() < self.rows.len() || selected_count > 0 {
                        format!("{action_label} ({})", targets.len())
                    } else {
                        action_label.to_string()
                    };
                    let tooltip = if selected_count > 0 {
                        format!("{} ({CMD_KEY}Enter)", t.run_selected_tip_prefix)
                    } else {
                        format!("{} ({CMD_KEY}Enter)", t.run_all_tip_prefix)
                    };
                    if run_shortcut
                        || ui
                            .add_enabled(can_run, theme::primary(&label))
                            .on_hover_text(tooltip)
                            .clicked()
                    {
                        if self.settings.has_operation()
                            && self.settings.destination == Destination::Replace
                        {
                            self.confirm_replace = true;
                        } else {
                            self.start_compression();
                        }
                    }
                    if self.import_rx.is_some() {
                        ui.spinner();
                        ui.label(t.importing_previews);
                    } else if self.dialog_rx.is_some() {
                        ui.label(t.selecting_files);
                    } else if replaced {
                        ui.label(t.originals_replaced_hint);
                    } else {
                        ui.vertical(|ui| {
                            let summary_line = if selected_count > 0 {
                                let selected_bytes: u64 = targets
                                    .iter()
                                    .map(|&index| self.rows[index].source.bytes)
                                    .sum();
                                format!(
                                    "{selected_count} / {} {} • {}",
                                    self.rows.len(),
                                    t.selected_suffix,
                                    format_bytes(selected_bytes)
                                )
                            } else {
                                format!(
                                    "{} {} • {}",
                                    targets.len(),
                                    t.images_word,
                                    format_bytes(
                                        targets
                                            .iter()
                                            .map(|&index| self.rows[index].source.bytes)
                                            .sum()
                                    )
                                )
                            };
                            ui.label(RichText::new(summary_line).strong());
                            ui.label(
                                RichText::new(format!(
                                    "Output {} • {}",
                                    self.settings.output_label(self.settings.language),
                                    if self.settings.resize {
                                        t.resize_active
                                    } else {
                                        t.original_dimensions
                                    }
                                ))
                                .small()
                                .color(theme::MUTED),
                            );
                        });
                    }
                    // Dopo una conversione riuscita, sulla stessa riga del
                    // bottone principale: a destra, stessa misura (230×40).
                    if self
                        .summary
                        .as_ref()
                        .is_some_and(|summary| summary.succeeded > 0)
                    {
                        if let Some(dir) = self.output_dir() {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(t.open_results_folder)
                                                .min_size(Vec2::new(230.0, 40.0)),
                                        )
                                        .on_hover_text(dir.display().to_string())
                                        .clicked()
                                    {
                                        integration::reveal(&dir);
                                    }
                                },
                            );
                        }
                    }
                });
                if let Some(summary) = &self.summary {
                    ui.add_space(theme::GAP);
                    ui.columns(3, |columns| {
                        for (column, (label, value, color)) in columns.iter_mut().zip([
                            (
                                if summary.cancelled {
                                    t.summary_interrupted
                                } else {
                                    t.summary_completed
                                },
                                format!(
                                    "{} {} · {} {}",
                                    summary.succeeded, t.images_word, summary.failed, t.errors_word
                                ),
                                theme::TEXT,
                            ),
                            (
                                t.summary_before_after,
                                format!(
                                    "{} → {}",
                                    format_bytes(summary.input),
                                    format_bytes(summary.output)
                                ),
                                theme::BLUE,
                            ),
                            (
                                t.summary_total_savings,
                                format!(
                                    "{} · {:.1}%",
                                    format_savings(summary.input as i128 - summary.output as i128),
                                    savings_percent(summary.input, summary.output)
                                ),
                                if summary.output <= summary.input {
                                    theme::SUCCESS
                                } else {
                                    theme::WARNING
                                },
                            ),
                        ]) {
                            egui::Frame::new()
                                .fill(theme::SURFACE)
                                .corner_radius(8)
                                .inner_margin(12)
                                .show(column, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(RichText::new(label).small().color(theme::MUTED));
                                    ui.label(RichText::new(value).size(18.0).strong().color(color));
                                });
                        }
                    });
                    if self.run_destination == Destination::Replace {
                        ui.label(
                            RichText::new(if summary.retained > 0 {
                                t.retained_note
                            } else {
                                t.replaced_note
                            })
                            .small()
                            .weak(),
                        );
                    }
                }
            });
    }

    pub(super) fn central_panel(&mut self, ctx: &egui::Context, blocked: bool) {
        let t = i18n::get(self.settings.language);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BACKGROUND)
                    .inner_margin(theme::PADDING),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(t.your_images);
                    let selected_count = self.selected_indices().len();
                    if selected_count > 0 {
                        ui.add_space(8.0);
                        if ui
                            .add_enabled(
                                !blocked,
                                egui::Button::new(
                                    RichText::new(format!(
                                        "{} ({selected_count})",
                                        t.remove_selected_prefix
                                    ))
                                    .color(theme::DANGER)
                                    .strong(),
                                ),
                            )
                            .on_hover_text(t.remove_selected_tip)
                            .clicked()
                        {
                            self.remove_selected();
                        }
                        if ui
                            .add_enabled(
                                !blocked,
                                egui::Button::new(RichText::new(t.deselect).small()),
                            )
                            .clicked()
                        {
                            self.select_visible(false);
                        }
                    } else if !self.rows.is_empty() {
                        ui.add_space(8.0);
                        if ui
                            .add_enabled(
                                !blocked,
                                egui::Button::new(RichText::new(t.select_all).small()),
                            )
                            .on_hover_text(format!("{} ({CMD_KEY}A)", t.select_all_tip_prefix))
                            .clicked()
                        {
                            self.select_visible(true);
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} {}", self.rows.len(), t.files_word))
                                .small()
                                .color(theme::BLUE),
                        );
                    });
                });
                // Il filtro sta su una riga sua: accanto ai comandi della
                // selezione veniva tagliato nelle finestre strette.
                if !self.rows.is_empty() {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !self.filter.is_empty()
                                && ui.small_button("×").on_hover_text(t.clear_filter).clicked()
                            {
                                self.filter.clear();
                            }
                            ui.add(
                                theme::text_input(&mut self.filter)
                                    .hint_text(theme::hint(t.filter_hint))
                                    .desired_width(210.0),
                            );
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(t.drag_hint).small().color(theme::MUTED),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                        });
                    });
                }
                ui.add_space(theme::GAP);
                if self.rows.is_empty() {
                    self.empty_state(ui, blocked);
                } else {
                    self.table(ui);
                }
            });
    }

    pub(super) fn empty_state(&mut self, ui: &mut egui::Ui, blocked: bool) {
        let t = i18n::get(self.settings.language);
        let height = ui.available_height();
        egui::Frame::new()
            .fill(theme::PANEL)
            .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
            .corner_radius(16)
            .inner_margin(24)
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(ui.available_width(), (height - 48.0).max(200.0)));
                ui.vertical_centered(|ui| {
                    ui.add_space(((height - 390.0) * 0.35).max(8.0));
                    self.idle_mascot.show(ui, 156.0);
                    ui.add_space(10.0);
                    ui.label(RichText::new(t.drop_title).size(26.0).strong());
                    ui.label(RichText::new(t.drop_subtitle).color(theme::MUTED));
                    ui.add_space(theme::GAP * 1.5);
                    if ui
                        .add_enabled(!blocked, theme::primary(t.choose_images))
                        .clicked()
                    {
                        self.choose(false);
                    }
                    ui.add_space(theme::GAP);
                    if ui
                        .add_enabled(
                            !blocked,
                            egui::Button::new(t.choose_folder).min_size(Vec2::new(190.0, 36.0)),
                        )
                        .clicked()
                    {
                        self.choose(true);
                    }
                    ui.add_space(theme::GAP);
                    if ui
                        .add_enabled(
                            !blocked,
                            egui::Button::new(t.fetch_from_web).min_size(Vec2::new(190.0, 36.0)),
                        )
                        .clicked()
                    {
                        self.web.open = true;
                    }
                    ui.add_space(14.0);
                    ui.label(
                        RichText::new(if cfg!(target_os = "macos") {
                            "JPEG · PNG · WebP · BMP · GIF · TIFF · HEIC"
                        } else {
                            "JPEG · PNG · WebP · BMP · GIF · TIFF"
                        })
                        .small()
                        .color(theme::BLUE),
                    );
                });
            });
    }

    pub(super) fn drop_overlay(&self, ctx: &egui::Context, blocked: bool) {
        let t = i18n::get(self.settings.language);
        if ctx.input(|input| !input.raw.hovered_files.is_empty()) {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("drop_overlay"),
            ));
            let rect = ctx.screen_rect();
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(210));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                if blocked { t.drop_busy } else { t.drop_ready },
                egui::FontId::proportional(26.0),
                Color32::WHITE,
            );
        }
    }
}
