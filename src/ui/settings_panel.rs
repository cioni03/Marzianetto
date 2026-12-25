//! Pannello laterale con le opzioni di elaborazione.
use super::*;

impl CompressorApp {
    pub(super) fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let t = i18n::get(self.settings.language);
        ui.heading(t.settings_heading);
        ui.label(
            RichText::new(t.settings_auto_saved)
                .small()
                .color(theme::MUTED),
        );
        ui.add_space(theme::GAP);
        let convert_on = self.settings.convert_format;
        theme::toggle_card(
            ui,
            "01",
            t.card_convert_title,
            &mut self.settings.convert_format,
            true,
            |ui| {
                if convert_on {
                    egui::ComboBox::from_id_salt("output_format")
                        .selected_text(self.settings.format.label())
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            for format in OutputFormat::ALL {
                                ui.selectable_value(
                                    &mut self.settings.format,
                                    format,
                                    format.label(),
                                );
                            }
                        });
                    ui.label(
                        RichText::new(t.transparency_hint)
                            .small()
                            .color(theme::MUTED),
                    );
                } else {
                    ui.label(
                        RichText::new(t.keep_original_format_hint)
                            .small()
                            .color(theme::MUTED),
                    );
                }
            },
        );
        let compress_on = self.settings.compression;
        let show_compress_body =
            compress_on || self.settings.convert_format || self.settings.resize;
        theme::toggle_card(
            ui,
            "02",
            t.card_compress_title,
            &mut self.settings.compression,
            show_compress_body,
            |ui| {
                if compress_on {
                    ui.horizontal(|ui| {
                        ui.label(t.quality_label);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{} / 100", self.settings.quality))
                                    .strong()
                                    .color(theme::ACCENT),
                            );
                        });
                    });
                    ui.spacing_mut().slider_width = ui.available_width();
                    ui.scope(|ui| {
                        // Con i colori della card il binario era invisibile e lo
                        // slider sembrava finire prima del bordo.
                        ui.visuals_mut().widgets.inactive.bg_fill = theme::BORDER;
                        ui.visuals_mut().selection.bg_fill = theme::ACCENT;
                        ui.add_enabled(
                            !self.settings.convert_format
                                || !matches!(
                                    self.settings.format,
                                    OutputFormat::Bmp | OutputFormat::Tiff | OutputFormat::Gif
                                ),
                            egui::Slider::new(&mut self.settings.quality, 0..=100)
                                .show_value(false),
                        );
                    });
                    let hint = match (self.settings.convert_format, self.settings.format) {
                        (false, _) => t.hint_orig_format,
                        (true, OutputFormat::Png) => t.hint_png,
                        (true, OutputFormat::Bmp | OutputFormat::Tiff | OutputFormat::Gif) => {
                            t.hint_fixed_quality
                        }
                        (true, OutputFormat::Jpeg) => t.hint_jpeg,
                        (true, OutputFormat::Avif) => t.hint_avif,
                        _ => t.hint_default_quality,
                    };
                    ui.label(RichText::new(hint).small().color(theme::MUTED));
                    theme::checkbox(
                        ui,
                        true,
                        &mut self.settings.skip_if_larger,
                        t.skip_if_larger,
                    )
                    .on_hover_text(t.skip_if_larger_tip);
                } else {
                    ui.label(
                        RichText::new(t.encode_only_hint)
                            .small()
                            .color(theme::MUTED),
                    );
                }
            },
        );
        let resize_on = self.settings.resize;
        theme::toggle_card(
            ui,
            "03",
            t.card_size_title,
            &mut self.settings.resize,
            resize_on,
            |ui| {
                ui.columns(2, |columns| {
                    for (column, (edge, label)) in columns.iter_mut().zip([
                        (ResizeEdge::Long, t.long_edge),
                        (ResizeEdge::Short, t.short_edge),
                    ]) {
                        if column
                            .add_sized(
                                [column.available_width(), 34.0],
                                theme::choice(label, self.settings.resize_edge == edge),
                            )
                            .clicked()
                        {
                            self.settings.resize_edge = edge;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(t.max_dimension);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        theme::number_input(ui, &mut self.settings.long_edge, 104.0, |v| {
                            v.range(1..=100_000).suffix(" px").speed(10)
                        });
                    });
                });
                ui.label(RichText::new(t.resize_hint).small().color(theme::MUTED));
            },
        );
        theme::card(ui, "04", t.card_dest_title, |ui| {
            if self.settings.has_operation() {
                for (destination, label) in [
                    (Destination::SiblingFolder, t.dest_sibling),
                    (Destination::SameFolder, t.dest_same),
                    (Destination::Replace, t.dest_replace),
                ] {
                    let text = RichText::new(label).color(if destination == Destination::Replace {
                        theme::WARNING
                    } else {
                        theme::TEXT
                    });
                    if ui
                        .add_sized(
                            [ui.available_width(), 34.0],
                            theme::choice(text, self.settings.destination == destination),
                        )
                        .clicked()
                    {
                        self.settings.destination = destination;
                    }
                }
                ui.label(
                    RichText::new(match self.settings.destination {
                        Destination::SiblingFolder => t.dest_sibling_hint,
                        Destination::SameFolder => t.dest_same_hint,
                        Destination::Replace => t.dest_replace_hint,
                    })
                    .small()
                    .color(
                        if self.settings.destination == Destination::Replace {
                            theme::WARNING
                        } else {
                            theme::MUTED
                        },
                    ),
                );
                // Il suffisso serve solo accanto agli originali: la cartella
                // separata si chiama da sola e la sostituzione non lo usa.
                if self.settings.destination == Destination::SameFolder {
                    ui.label(t.file_suffix);
                    ui.add(
                        theme::text_input(&mut self.settings.suffix)
                            .desired_width(ui.available_width()),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{}{}.{}",
                            t.example_prefix,
                            self.settings.file_suffix(),
                            if self.settings.convert_format {
                                self.settings.format.extension()
                            } else {
                                t.original_ext
                            }
                        ))
                        .small()
                        .color(theme::BLUE),
                    );
                }
            } else {
                if self.dest_folder_rx.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(t.selecting_files);
                    });
                } else if ui
                    .add_sized(
                        [ui.available_width(), 34.0],
                        egui::Button::new(t.dest_choose_folder),
                    )
                    .clicked()
                {
                    self.choose_dest_folder();
                }
                if let Some(dir) = &self.settings.download_dir {
                    let folder_name = dir
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| dir.display().to_string());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(t.dest_selected_folder_prefix)
                                .small()
                                .color(theme::MUTED),
                        );
                        ui.monospace(RichText::new(folder_name).small().color(theme::BLUE))
                            .on_hover_text(dir.display().to_string());
                    });
                } else {
                    ui.label(
                        RichText::new(t.dest_choose_folder_hint)
                            .small()
                            .color(theme::MUTED),
                    );
                }
            }
        });
        if let Err(err) = self.settings.validate() {
            ui.colored_label(theme::DANGER, err.to_string());
        }
        let strip_on = self.settings.strip_metadata;
        theme::toggle_card(
            ui,
            "05",
            t.card_privacy_title,
            &mut self.settings.strip_metadata,
            true,
            |ui| {
                ui.label(
                    RichText::new(if strip_on {
                        t.strip_on_hint
                    } else {
                        t.strip_off_hint
                    })
                    .small()
                    .color(theme::MUTED),
                );
            },
        );
        if let Some(error) = &self.settings_error {
            ui.colored_label(theme::DANGER, error);
        }
    }
}
