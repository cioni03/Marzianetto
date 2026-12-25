//! Tabella delle immagini importate.
use super::*;

impl CompressorApp {
    pub(super) fn table(&mut self, ui: &mut egui::Ui) {
        // Azioni delle icone della riga: raccolte durante il rendering e
        // applicate dopo, perché il corpo della tabella prende in prestito
        // self.rows. Le icone restano sempre al loro posto: durante
        // l'elaborazione sono solo disattivate, così il layout non salta.
        let mut remove_index: Option<usize> = None;
        let mut reveal_index: Option<usize> = None;
        let mut toggle_indices: Vec<(usize, bool, bool)> = Vec::new();
        let mut toggle_all: Option<bool> = None;
        let mut bulk_remove = false;
        let mut sort_request: Option<SortColumn> = None;
        let editable = self.work_rx.is_none() && self.import_rx.is_none();
        let shift_held = ui.input(|i| i.modifiers.shift);

        let visible = self.visible_indices();

        if editable && !self.dialog_open() {
            let select_all_shortcut = !ui.ctx().wants_keyboard_input()
                && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::A));
            if select_all_shortcut {
                let all_selected = visible.iter().all(|&index| self.rows[index].selected);
                toggle_all = Some(!all_selected);
            }

            let delete_shortcut = !ui.ctx().wants_keyboard_input()
                && ui.input(|i| {
                    i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace)
                });
            if delete_shortcut {
                bulk_remove = true;
            }
        }

        let t = i18n::get(self.settings.language);
        if visible.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(t.no_filter_match).color(theme::MUTED));
                if ui.button(t.clear_filter).clicked() {
                    self.filter.clear();
                }
            });
            return;
        }

        // Un'altezza per riga, misurata sull'anteprima reale: le immagini
        // panoramiche non sprecano lo spazio verticale di quelle quadrate.
        let heights: Vec<f32> = visible
            .iter()
            .map(|&index| preview_row_height(&self.rows[index]))
            .collect();
        let active_sort = self.sort_column;
        let sort_asc = self.sort_ascending;
        // Alla larghezza minima della finestra le misure comode spingevano il
        // pulsante della cartella sotto le impostazioni.
        let compact = ui.available_width() < 720.0;
        let width = |wide: f32, narrow: f32| if compact { narrow } else { wide };
        TableBuilder::new(ui)
            .striped(true)
            // Colonne fisse: la colonna del nome assorbe lo spazio in più e
            // la tabella riempie la finestra senza mai uscirne. Contenuto
            // centrato in verticale dentro righe compatte.
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(width(34.0, 24.0)))
            .column(Column::exact(width(68.0, 60.0)))
            .column(Column::remainder().at_least(width(130.0, 90.0)))
            .column(Column::exact(width(68.0, 54.0)))
            .column(Column::exact(width(85.0, 74.0)))
            .column(Column::exact(width(85.0, 74.0)))
            .column(Column::exact(width(112.0, 88.0)))
            .column(Column::exact(width(76.0, 62.0)))
            .header(36.0, |mut header| {
                header.col(|ui| {
                    let all_selected =
                        !visible.is_empty() && visible.iter().all(|&i| self.rows[i].selected);
                    let mut checked = all_selected;
                    if theme::checkbox(ui, editable, &mut checked, "")
                        .on_hover_text(if all_selected {
                            t.deselect_all_cb
                        } else {
                            t.select_all_cb
                        })
                        .clicked()
                    {
                        toggle_all = Some(!all_selected);
                    }
                });
                for (name, sort_col) in [
                    (t.col_photo, None),
                    (t.col_name, Some(SortColumn::Name)),
                    (t.col_format, Some(SortColumn::Format)),
                    (t.col_original, Some(SortColumn::InputSize)),
                    (t.col_output, Some(SortColumn::OutputSize)),
                    (t.col_savings, Some(SortColumn::Savings)),
                    ("", None),
                ] {
                    header.col(|ui| {
                        if let Some(col) = sort_col {
                            let label = if active_sort == Some(col) {
                                format!("{name} {}", if sort_asc { "↑" } else { "↓" })
                            } else {
                                name.to_string()
                            };
                            let color = if active_sort == Some(col) {
                                theme::ACCENT
                            } else {
                                theme::MUTED
                            };
                            if ui
                                .add_enabled(
                                    editable,
                                    egui::Button::new(
                                        RichText::new(label).small().strong().color(color),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text(t.sort_tip)
                                .clicked()
                            {
                                sort_request = Some(col);
                            }
                        } else {
                            ui.label(RichText::new(name).small().strong().color(theme::MUTED));
                        }
                    });
                }
            })
            .body(|body| {
                body.heterogeneous_rows(heights.into_iter(), |mut table_row| {
                    let index = visible[table_row.index()];
                    let row = &self.rows[index];
                    table_row.set_selected(row.selected);
                    table_row.col(|ui| {
                        let mut checked = row.selected;
                        if theme::checkbox(ui, editable, &mut checked, "").changed() {
                            toggle_indices.push((index, checked, shift_held));
                        }
                    });
                    table_row.col(|ui| {
                        // Spaziatura ridotta tra miniatura e dimensioni.
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.vertical_centered(|ui| {
                            ui.add(
                                egui::Image::new(&row.texture)
                                    .max_size(Vec2::new(56.0, 56.0))
                                    .corner_radius(6),
                            )
                            .on_hover_ui(|ui| {
                                ui.add(
                                    egui::Image::new(&row.texture)
                                        .max_size(Vec2::new(480.0, 360.0)),
                                );
                                ui.strong(
                                    row.source
                                        .path
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy(),
                                );
                                ui.label(i18n::fill(
                                    t.exact_size,
                                    &[&row.source.bytes, &format_bytes(row.source.bytes)],
                                ));
                                ui.label(format!(
                                    "{} × {} px • {}",
                                    row.source.dimensions[0],
                                    row.source.dimensions[1],
                                    format_label(&row.source.format)
                                ));
                                if row.replaced {
                                    ui.colored_label(theme::WARNING, t.replaced_preview_note);
                                }
                            });
                            // Dimensioni in pixel sempre visibili sotto la miniatura.
                            ui.label(
                                RichText::new(format!(
                                    "{}×{}",
                                    row.source.dimensions[0], row.source.dimensions[1]
                                ))
                                .small()
                                .color(theme::MUTED),
                            );
                        });
                    });
                    table_row.col(|ui| {
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(
                                        row.source
                                            .path
                                            .file_name()
                                            .unwrap_or_default()
                                            .to_string_lossy(),
                                    )
                                    .strong(),
                                )
                                .truncate(),
                            )
                            .on_hover_text(row.source.path.display().to_string());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(
                                        row.source
                                            .path
                                            .parent()
                                            .unwrap_or(&row.source.path)
                                            .to_string_lossy(),
                                    )
                                    .small()
                                    .weak(),
                                )
                                .truncate(),
                            )
                            .on_hover_text(row.source.path.display().to_string());
                        });
                    });
                    table_row.col(|ui| {
                        ui.label(
                            RichText::new(format_label(&row.source.format))
                                .small()
                                .color(theme::BLUE),
                        );
                    });
                    table_row.col(|ui| {
                        ui.label(format_bytes(row.source.bytes))
                            .on_hover_text(format!("{} byte", row.source.bytes));
                    });
                    table_row.col(|ui| {
                        if let Status::Done(result) = &row.status {
                            ui.label(format_bytes(result.output_bytes))
                                .on_hover_text(format!(
                                    "{}\n{} byte",
                                    result.path.display(),
                                    result.output_bytes
                                ));
                        } else {
                            ui.weak("—");
                        }
                    });
                    table_row.col(|ui| match &row.status {
                        Status::Ready => {
                            ui.weak(t.status_ready);
                        }
                        Status::Working => {
                            ui.spinner();
                            ui.label(t.status_working);
                        }
                        Status::Error(error) => {
                            ui.colored_label(theme::DANGER, t.status_error)
                                .on_hover_text(error);
                        }
                        Status::Done(result) => {
                            ui.vertical(|ui| {
                                let color = if result.saved_bytes() >= 0 {
                                    theme::SUCCESS
                                } else {
                                    theme::WARNING
                                };
                                ui.colored_label(color, format!("{:.1}%", result.saved_percent()));
                                ui.label(
                                    RichText::new(format_savings(result.saved_bytes())).small(),
                                );
                                if let Some(warning) = &result.warning {
                                    ui.colored_label(theme::WARNING, t.status_warning)
                                        .on_hover_text(warning);
                                }
                            });
                        }
                    });
                    // Rimuovi dalla lista e apri la cartella del file: sempre
                    // visibili e disattivate durante l'elaborazione, così il
                    // layout resta stabile frame dopo frame.
                    table_row.col(|ui| {
                        ui.spacing_mut().button_padding = Vec2::new(6.0, 3.0);
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    editable,
                                    egui::Button::new(
                                        RichText::new("🗑").size(12.0).color(theme::DANGER),
                                    )
                                    .min_size(Vec2::new(28.0, 26.0)),
                                )
                                .on_hover_text(t.remove_row_tip)
                                .on_disabled_hover_text(t.wait_processing_tip)
                                .clicked()
                            {
                                remove_index = Some(index);
                            }
                            if ui
                                .add_enabled(
                                    editable,
                                    egui::Button::new(
                                        RichText::new("🗀").size(14.0).color(theme::BLUE),
                                    )
                                    .min_size(Vec2::new(28.0, 26.0)),
                                )
                                .on_hover_text(t.reveal_row_tip)
                                .clicked()
                            {
                                reveal_index = Some(index);
                            }
                        });
                    });
                });
            });
        for (index, new_val, shift) in toggle_indices {
            if shift {
                if let Some(last) = self.last_selected {
                    let start = last.min(index);
                    let end = last.max(index);
                    for &idx in visible.iter().filter(|idx| (start..=end).contains(idx)) {
                        self.rows[idx].selected = new_val;
                    }
                } else {
                    if let Some(r) = self.rows.get_mut(index) {
                        r.selected = new_val;
                    }
                    self.last_selected = Some(index);
                }
            } else {
                if let Some(r) = self.rows.get_mut(index) {
                    r.selected = new_val;
                }
                self.last_selected = Some(index);
            }
        }
        if let Some(all_state) = toggle_all {
            self.select_visible(all_state);
        }
        if bulk_remove && editable {
            self.remove_selected();
        }
        if let Some(index) = remove_index {
            if index < self.rows.len() {
                self.rows.remove(index);
                self.last_selected = None;
                if self.rows.is_empty() {
                    self.summary = None;
                }
            }
        }
        if let Some(col) = sort_request {
            if editable {
                self.sort_rows(col);
            }
        }
        if let Some(index) = reveal_index {
            if let Some(row) = self.rows.get(index) {
                integration::reveal_in_folder(&row.source.path);
            }
        }
    }
}

/// Altezza di una riga della tabella: l'anteprima viene ridotta a 56 px dal
/// lato maggiore senza mai ingrandirla, sotto sta l'etichetta delle
/// dimensioni e il resto delle colonne fissa un minimo (nome su due righe).
pub(super) fn preview_row_height(row: &Row) -> f32 {
    let [width, height] = row.source.dimensions;
    let factor = 1.0_f32
        .min(56.0 / width.max(1) as f32)
        .min(56.0 / height.max(1) as f32);
    (height as f32 * factor + 3.0 + 15.0).max(48.0)
}
