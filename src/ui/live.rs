//! Pannello mostrato durante l'elaborazione.
use super::*;

impl CompressorApp {
    pub(super) fn live_conversion_panel(&mut self, ui: &mut egui::Ui) {
        let t = i18n::get(self.settings.language);
        let total = self.run_total.max(1);
        let done = self.completed.min(total);
        let remaining_count = total.saturating_sub(done);
        let progress = done as f32 / total as f32;
        let pct = (progress * 100.0).round() as u32;

        // Hero stage: mascotte grande direttamente su #0D142F senza bordi.
        ui.vertical_centered(|ui| {
            self.mascot.show_frameless(ui, 224.0);
            ui.add_space(4.0);
            let (phase_text, phase_color) = if self.work_rx.is_none() {
                (t.live_completed, theme::SUCCESS)
            } else if self.mascot.is_shrinking() {
                (t.live_photo_shrunk, theme::SUCCESS)
            } else {
                (t.live_compressing, theme::BLUE)
            };
            ui.label(
                RichText::new(phase_text)
                    .size(16.0)
                    .strong()
                    .color(phase_color),
            );
            if let Some(current) = &self.live.current_file {
                ui.add(
                    egui::Label::new(RichText::new(current).small().color(theme::MUTED)).truncate(),
                );
            }
        });

        ui.add_space(12.0);

        let card_frame = || {
            egui::Frame::new()
                .fill(theme::SURFACE)
                .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                .corner_radius(12)
                .inner_margin(12)
        };

        // Card 1: Loader carino con percentuale, barra arrotondata, ETA e velocità.
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{pct}%"))
                        .size(26.0)
                        .strong()
                        .color(theme::ACCENT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!("{done} / {total} {}", t.images_word))
                                .strong()
                                .color(theme::TEXT),
                        );
                        let left_label = if remaining_count == 1 {
                            t.live_left_one.to_string()
                        } else if t.live_left_many_prefix.is_empty() {
                            format!("{remaining_count} {}", t.live_eta_suffix)
                        } else {
                            format!(
                                "{} {remaining_count} {}",
                                t.live_left_many_prefix, t.images_word
                            )
                        };
                        ui.label(RichText::new(left_label).small().color(theme::MUTED));
                    });
                });
            });

            ui.add_space(8.0);
            let bar_height = 10.0;
            let (rect, _) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), bar_height),
                egui::Sense::hover(),
            );
            let painter = ui.painter();
            let radius = bar_height * 0.5;
            painter.rect_filled(rect, radius, theme::BACKGROUND);
            if progress > 0.0 {
                let fill_w = (rect.width() * progress).max(bar_height);
                let fill_rect = egui::Rect::from_min_size(
                    rect.min,
                    Vec2::new(fill_w.min(rect.width()), bar_height),
                );
                painter.rect_filled(fill_rect, radius, theme::ACCENT);
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if let Some(started) = self.work_started {
                    let elapsed = started.elapsed().as_secs_f64();
                    let elapsed_label =
                        format!("{} {}", t.live_elapsed_prefix, format_eta(elapsed));
                    ui.label(RichText::new(elapsed_label).small().color(theme::MUTED));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if done > 0 && done < total {
                            let remaining_secs = (elapsed / done as f64) * (total - done) as f64;
                            let eta_label =
                                format!("~{} {}", format_eta(remaining_secs), t.live_eta_suffix);
                            ui.label(RichText::new(eta_label).small().strong().color(theme::BLUE));
                        } else if done > 0 && elapsed > 0.1 {
                            let speed = done as f64 / elapsed;
                            ui.label(
                                RichText::new(format!("{speed:.1} {}", t.live_photos_per_sec))
                                    .small()
                                    .color(theme::BLUE),
                            );
                        }
                    });
                }
            });
        });

        ui.add_space(8.0);

        // Card 2: Dati di compressione in tempo reale.
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(t.live_compression_heading)
                    .small()
                    .strong()
                    .color(theme::MUTED),
            );
            ui.add_space(4.0);
            if self.live.succeeded > 0 {
                let saved = self.live.input as i128 - self.live.output as i128;
                let saved_pct = savings_percent(self.live.input, self.live.output);
                let save_color = if self.live.output <= self.live.input {
                    theme::SUCCESS
                } else {
                    theme::WARNING
                };
                ui.label(
                    RichText::new(format!("{} · {:.1}%", format_savings(saved), saved_pct))
                        .size(20.0)
                        .strong()
                        .color(save_color),
                );
                ui.label(
                    RichText::new(format!(
                        "{} → {}",
                        format_bytes(self.live.input),
                        format_bytes(self.live.output)
                    ))
                    .color(theme::BLUE),
                );

                // Mini barra visiva Prima -> Dopo
                if self.live.input > 0 {
                    ui.add_space(6.0);
                    let ratio = (self.live.output as f32 / self.live.input as f32).clamp(0.02, 1.0);
                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 6.0),
                        egui::Sense::hover(),
                    );
                    let painter = ui.painter();
                    painter.rect_filled(rect, 3.0, theme::BACKGROUND);
                    let out_rect = egui::Rect::from_min_size(
                        rect.min,
                        Vec2::new(rect.width() * ratio, rect.height()),
                    );
                    painter.rect_filled(out_rect, 3.0, theme::BLUE);
                }
            } else {
                ui.label(
                    RichText::new(t.live_waiting_first)
                        .small()
                        .color(theme::MUTED),
                );
            }

            if self.live.failed > 0 {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("{} {}", self.live.failed, t.errors_word))
                        .small()
                        .strong()
                        .color(theme::DANGER),
                );
            }
        });

        // Card 3: Risultato dell'ultima foto completata.
        if let Some((name, in_bytes, out_bytes)) = &self.live.last_completed {
            ui.add_space(8.0);
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(t.live_last_photo)
                        .small()
                        .strong()
                        .color(theme::MUTED),
                );
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(RichText::new(name).strong().color(theme::TEXT)).truncate(),
                );
                let pct_one = savings_percent(*in_bytes, *out_bytes);
                let col = if out_bytes <= in_bytes {
                    theme::SUCCESS
                } else {
                    theme::WARNING
                };
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} → {}",
                            format_bytes(*in_bytes),
                            format_bytes(*out_bytes)
                        ))
                        .small()
                        .color(theme::BLUE),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{pct_one:.1}%"))
                                .small()
                                .strong()
                                .color(col),
                        );
                    });
                });
            });
        }

        if self.work_rx.is_some() {
            ui.add_space(12.0);
            let cancel_requested = self.cancel.load(Ordering::Relaxed);
            if ui
                .add_enabled(
                    !cancel_requested,
                    egui::Button::new(t.stop_after_current)
                        .min_size(Vec2::new(ui.available_width(), 38.0)),
                )
                .clicked()
            {
                self.cancel.store(true, Ordering::Relaxed);
            }
        }
    }
}

pub(super) fn format_eta(seconds: f64) -> String {
    let secs = seconds.ceil().max(1.0) as u64;
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}
