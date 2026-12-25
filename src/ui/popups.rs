//! Preferenze, conferme e finestre di messaggio.
use super::*;

impl CompressorApp {
    pub(super) fn preferences_popup(&mut self, ctx: &egui::Context) {
        let t = i18n::get(self.settings.language);
        theme::dialog(ctx, "app_preferences").show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(t.prefs_title);
            ui.add_space(theme::GAP);
            // Con testi lunghi e finestra piccola le card scorrono, così
            // «Chiudi» resta sempre raggiungibile.
            egui::ScrollArea::vertical()
                .max_height((ctx.screen_rect().height() - 170.0).max(200.0))
                .show(ui, |ui| {
                    theme::card(ui, "01", t.prefs_language_title, |ui| {
                        egui::ComboBox::from_id_salt("language_select")
                            .selected_text(self.settings.language.label())
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                for lang in Language::ALL {
                                    ui.selectable_value(
                                        &mut self.settings.language,
                                        lang,
                                        lang.label(),
                                    );
                                }
                            });
                        ui.label(
                            RichText::new(t.prefs_language_hint)
                                .small()
                                .color(theme::MUTED),
                        );
                    });

                    theme::card(ui, "02", t.prefs_updates_title, |ui| {
                        theme::checkbox(
                            ui,
                            true,
                            &mut self.settings.check_updates,
                            t.prefs_check_updates,
                        );
                        ui.label(
                            RichText::new(if self.settings.check_updates {
                                t.prefs_updates_on_hint
                            } else {
                                t.prefs_updates_off_hint
                            })
                            .small()
                            .color(theme::MUTED),
                        );
                        #[cfg(target_os = "macos")]
                        {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(
                                        !self.updater.checking(),
                                        egui::Button::new(t.prefs_check_now),
                                    )
                                    .clicked()
                                {
                                    self.updater
                                        .check_now(ui.ctx(), self.settings.skipped_update.clone());
                                }
                                if self.updater.checking() {
                                    ui.spinner();
                                    ui.label(
                                        RichText::new(t.prefs_checking).small().color(theme::MUTED),
                                    );
                                }
                            });
                        }
                        #[cfg(not(target_os = "macos"))]
                        ui.label(
                            RichText::new(t.prefs_updates_desktop_note)
                                .small()
                                .color(theme::MUTED),
                        );
                    });

                    theme::card(ui, "03", t.prefs_context_title, |ui| {
                        ui.label(integration::description());
                        ui.add_space(4.0);
                        ui.colored_label(
                            if self.integration_installed {
                                theme::SUCCESS
                            } else {
                                theme::MUTED
                            },
                            if self.integration_installed {
                                t.prefs_context_installed
                            } else {
                                t.prefs_context_not_installed
                            },
                        );
                        ui.label(
                            RichText::new(t.prefs_context_note)
                                .small()
                                .color(theme::MUTED),
                        );
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let ready = !self.busy();
                            if ui
                                .add_enabled(
                                    ready,
                                    theme::primary(if self.integration_installed {
                                        t.prefs_context_reinstall
                                    } else {
                                        t.prefs_context_install
                                    }),
                                )
                                .clicked()
                            {
                                self.change_integration(true);
                            }
                            if ui
                                .add_enabled(
                                    ready && self.integration_installed,
                                    egui::Button::new(t.prefs_context_remove)
                                        .min_size(Vec2::new(120.0, 40.0)),
                                )
                                .clicked()
                            {
                                self.change_integration(false);
                            }
                        });
                        if self.integration_rx.is_some() {
                            ui.spinner();
                        }
                        if let Some(message) = &self.integration_message {
                            ui.separator();
                            ui.label(message);
                        }
                    });
                });
            ui.add_space(theme::GAP);
            if ui.button(t.close).clicked() {
                self.show_preferences = false;
            }
        });
    }

    pub(super) fn popups(&mut self, ctx: &egui::Context) {
        self.web.show(ctx, &mut self.settings);
        if self.show_preferences {
            self.preferences_popup(ctx);
        }
        let t = i18n::get(self.settings.language);
        if self.confirm_close {
            theme::dialog(ctx, "close_prompt").show(ctx, |ui| {
                ui.heading(t.close_prompt_title);
                ui.label(t.close_prompt_body);
                ui.horizontal(|ui| {
                    if ui.button(t.close_prompt_continue).clicked() {
                        self.confirm_close = false;
                    }
                    if ui.button(t.close_prompt_stop).clicked() {
                        self.cancel.store(true, Ordering::Relaxed);
                        self.close_after_work = true;
                        self.confirm_close = false;
                    }
                });
            });
        }
        if self.pending_folders.front().is_some() {
            theme::dialog(ctx, "folder_prompt").show(ctx, |ui| {
                ui.heading(t.folder_prompt_title);
                ui.label(t.folder_prompt_body);
                if let Some(paths) = self.pending_folders.front() {
                    for path in paths.iter().filter(|path| path.is_dir()).take(4) {
                        ui.label(RichText::new(path.display().to_string()).small().weak());
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(t.folder_prompt_subfolders).clicked() {
                        if let Some(paths) = self.pending_folders.pop_front() {
                            self.start_import(paths, true);
                        }
                    }
                    if ui.button(t.folder_prompt_main_only).clicked() {
                        if let Some(paths) = self.pending_folders.pop_front() {
                            self.start_import(paths, false);
                        }
                    }
                    if ui.button(t.cancel).clicked() {
                        self.pending_folders.pop_front();
                    }
                });
            });
        }
        if self.confirm_replace {
            let count = self.target_indices().len();
            theme::dialog(ctx, "replace_prompt").show(ctx, |ui| {
                ui.heading(t.replace_prompt_title);
                ui.label(format!("{count} {}", t.images_word));
                ui.label(t.replace_prompt_note);
                ui.horizontal(|ui| {
                    if ui.button(t.cancel).clicked() {
                        self.confirm_replace = false;
                    }
                    if ui
                        .button(RichText::new(t.replace_prompt_confirm).color(theme::DANGER))
                        .clicked()
                    {
                        self.confirm_replace = false;
                        self.start_compression();
                    }
                });
            });
        }
        if self.show_messages {
            egui::Window::new(t.messages_window_title)
                .open(&mut self.show_messages)
                .default_width(600.0)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(350.0)
                        .show(ui, |ui| {
                            for message in &self.messages {
                                ui.label(message);
                                ui.separator();
                            }
                        });
                });
        }
    }

    pub(super) fn change_integration(&mut self, install: bool) {
        let (tx, rx) = mpsc::channel();
        self.integration_rx = Some(rx);
        self.integration_message = None;
        std::thread::spawn(move || {
            let result = if install {
                integration::install()
            } else {
                integration::uninstall()
            }
            .map_err(|error| format!("{error:#}"));
            let _ = tx.send((integration::installed(), result));
        });
    }
}
