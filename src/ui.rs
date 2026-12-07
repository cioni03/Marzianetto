use crate::{
    compressor::{self, CompressionEvent},
    i18n,
    importer::{self, ImportEvent},
    integration,
    mascot::{IdleMascot, MascotPlayer},
    model::{format_bytes, format_savings, savings_percent, CompressionResult, Source},
    settings::{Destination, Language, OutputFormat, ResizeEdge, Settings},
    theme,
    web_ui::WebImport,
};
use eframe::egui::{self, Color32, RichText, TextureHandle, Vec2};
use egui_extras::{Column, TableBuilder};
use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
        Arc,
    },
    time::{Duration, Instant},
};

const CMD_KEY: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortColumn {
    Name,
    Format,
    InputSize,
    OutputSize,
    Savings,
}

enum Status {
    Ready,
    Working,
    Done(CompressionResult),
    Error(String),
}

struct Row {
    source: Source,
    texture: TextureHandle,
    status: Status,
    replaced: bool,
    selected: bool,
}

#[derive(Default)]
struct Summary {
    input: u64,
    output: u64,
    succeeded: usize,
    failed: usize,
    retained: usize,
    cancelled: bool,
}

#[derive(Default)]
struct LiveStats {
    input: u64,
    output: u64,
    succeeded: usize,
    failed: usize,
    current_file: Option<String>,
    last_completed: Option<(String, u64, u64)>,
}

pub struct CompressorApp {
    logo: TextureHandle,
    settings: Settings,
    save_due: Option<Instant>,
    settings_error: Option<String>,
    rows: Vec<Row>,
    last_selected: Option<usize>,
    filter: String,
    sort_column: Option<SortColumn>,
    sort_ascending: bool,
    import_rx: Option<Receiver<ImportEvent>>,
    work_rx: Option<Receiver<CompressionEvent>>,
    dialog_rx: Option<Receiver<Option<Vec<PathBuf>>>>,
    dest_folder_rx: Option<Receiver<Option<PathBuf>>>,
    pending_folders: VecDeque<Vec<PathBuf>>,
    confirm_replace: bool,
    confirm_close: bool,
    close_after_work: bool,
    cancel: Arc<AtomicBool>,
    completed: usize,
    run_total: usize,
    run_indices: HashSet<usize>,
    work_started: Option<Instant>,
    summary: Option<Summary>,
    run_destination: Destination,
    messages: Vec<String>,
    show_messages: bool,
    show_preferences: bool,
    web: WebImport,
    integration_installed: bool,
    integration_rx: Option<Receiver<(bool, Result<String, String>)>>,
    integration_message: Option<String>,
    mascot: MascotPlayer,
    idle_mascot: IdleMascot,
    live: LiveStats,
    #[cfg(target_os = "macos")]
    updater: crate::updater::Updater,
}

impl CompressorApp {
    pub fn new(cc: &eframe::CreationContext<'_>, paths: Vec<PathBuf>) -> Self {
        theme::apply(&cc.egui_ctx);
        let logo_image =
            image::load_from_memory(include_bytes!("../packaging/assets/marzianetto.png"))
                .expect("embedded marzianetto icon must be a valid PNG")
                .to_rgba8();
        let logo = cc.egui_ctx.load_texture(
            "marzianetto-app-icon",
            egui::ColorImage::from_rgba_unmultiplied(
                [logo_image.width() as usize, logo_image.height() as usize],
                logo_image.as_raw(),
            ),
            egui::TextureOptions::LINEAR,
        );
        let (settings, settings_error) = match Settings::load() {
            Ok(settings) => (settings, None),
            Err(err) => (
                Settings::default(),
                Some(format!("Impostazioni non caricate: {err:#}")),
            ),
        };
        // Con il controllo disattivato l'updater resta spento: nessuna rete all'avvio.
        #[cfg(target_os = "macos")]
        let updater = if settings.check_updates {
            crate::updater::Updater::start(&cc.egui_ctx, settings.skipped_update.clone())
        } else {
            crate::updater::Updater::default()
        };
        let mut app = Self {
            logo,
            settings,
            settings_error,
            save_due: None,
            rows: Vec::new(),
            last_selected: None,
            filter: String::new(),
            sort_column: None,
            sort_ascending: true,
            import_rx: None,
            work_rx: None,
            dialog_rx: None,
            dest_folder_rx: None,
            pending_folders: VecDeque::new(),
            confirm_replace: false,
            confirm_close: false,
            close_after_work: false,
            cancel: Arc::new(AtomicBool::new(false)),
            completed: 0,
            run_total: 0,
            run_indices: HashSet::new(),
            work_started: None,
            summary: None,
            run_destination: Destination::SiblingFolder,
            messages: Vec::new(),
            show_messages: false,
            show_preferences: false,
            web: WebImport::default(),
            integration_installed: integration::installed(),
            integration_rx: None,
            integration_message: None,
            mascot: MascotPlayer::default(),
            idle_mascot: IdleMascot::default(),
            live: LiveStats::default(),
            #[cfg(target_os = "macos")]
            updater,
        };
        if !paths.is_empty() {
            app.receive_paths(paths);
        }
        app
    }

    fn busy(&self) -> bool {
        self.import_rx.is_some()
            || self.work_rx.is_some()
            || self.dialog_rx.is_some()
            || self.dest_folder_rx.is_some()
            || self.integration_rx.is_some()
            || self.web.active()
    }

    fn remove_selected(&mut self) {
        self.rows.retain(|r| !r.selected);
        self.last_selected = None;
        if self.rows.is_empty() {
            self.summary = None;
        }
    }

    fn message(&mut self, text: String) {
        if self.messages.len() >= 200 {
            self.messages.remove(0);
        }
        self.messages.push(text);
    }

    fn choose(&mut self, folder: bool) {
        let (tx, rx) = mpsc::channel();
        self.dialog_rx = Some(rx);
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new().set_title(if folder {
                "Aggiungi cartella"
            } else {
                "Aggiungi immagini"
            });
            let paths = if folder {
                dialog.pick_folder().map(|path| vec![path])
            } else {
                dialog
                    .add_filter(
                        "Immagini",
                        &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff"],
                    )
                    .pick_files()
            };
            let _ = tx.send(paths);
        });
    }

    fn choose_dest_folder(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.dest_folder_rx = Some(rx);
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("Cartella di destinazione")
                .pick_folder();
            let _ = tx.send(picked);
        });
    }

    fn receive_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.iter().any(|path| path.is_dir()) {
            self.pending_folders.push_back(paths);
        } else {
            self.start_import(paths, false);
        }
    }

    fn start_import(&mut self, paths: Vec<PathBuf>, recursive: bool) {
        let known: HashSet<_> = self
            .rows
            .iter()
            .map(|row| row.source.path.clone())
            .collect();
        // Backpressure: al massimo otto anteprime attendono l'upload sulla GPU.
        let (tx, rx) = mpsc::sync_channel(8);
        self.import_rx = Some(rx);
        self.summary = None;
        std::thread::spawn(move || importer::import(paths, recursive, known, tx));
    }

    fn target_indices(&self) -> Vec<usize> {
        let selected: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| row.selected.then_some(index))
            .collect();
        if selected.is_empty() {
            (0..self.rows.len()).collect()
        } else {
            selected
        }
    }

    fn sort_rows(&mut self, column: SortColumn) {
        if self.sort_column == Some(column) {
            self.sort_ascending = !self.sort_ascending;
        } else {
            self.sort_column = Some(column);
            self.sort_ascending = matches!(column, SortColumn::Name | SortColumn::Format);
        }
        let ascending = self.sort_ascending;
        self.rows.sort_by(|a, b| {
            let ord = match column {
                SortColumn::Name => {
                    let na = a
                        .source
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_ascii_lowercase();
                    let nb = b
                        .source
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_ascii_lowercase();
                    na.cmp(&nb)
                }
                SortColumn::Format => a.source.format.cmp(&b.source.format),
                SortColumn::InputSize => a.source.bytes.cmp(&b.source.bytes),
                SortColumn::OutputSize => {
                    let oa = match &a.status {
                        Status::Done(r) => Some(r.output_bytes),
                        _ => None,
                    };
                    let ob = match &b.status {
                        Status::Done(r) => Some(r.output_bytes),
                        _ => None,
                    };
                    oa.cmp(&ob)
                }
                SortColumn::Savings => {
                    let sa = match &a.status {
                        Status::Done(r) => Some(r.saved_bytes()),
                        _ => None,
                    };
                    let sb = match &b.status {
                        Status::Done(r) => Some(r.saved_bytes()),
                        _ => None,
                    };
                    sa.cmp(&sb)
                }
            };
            if ascending {
                ord
            } else {
                ord.reverse()
            }
        });
        self.last_selected = None;
    }

    fn start_compression(&mut self) {
        if let Err(err) = self.settings.validate() {
            self.message(err.to_string());
            self.show_messages = true;
            return;
        }
        let targets = self.target_indices();
        let jobs: Vec<(usize, Source)> = targets
            .iter()
            .map(|&index| (index, self.rows[index].source.clone()))
            .collect();
        for &index in &targets {
            self.rows[index].status = Status::Ready;
        }
        self.completed = 0;
        self.run_total = jobs.len();
        self.run_indices = targets.into_iter().collect();
        self.work_started = Some(Instant::now());
        self.summary = None;
        self.live = LiveStats::default();
        self.mascot.start();
        self.run_destination = if self.settings.has_operation() {
            self.settings.destination
        } else {
            Destination::SiblingFolder
        };
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let settings = self.settings.clone();
        let (tx, rx) = mpsc::channel();
        self.work_rx = Some(rx);
        std::thread::spawn(move || compressor::run_indexed(jobs, settings, tx, cancel));
    }

    fn poll(&mut self, ctx: &egui::Context) {
        // Il download dal web finito consegna i file alla pipeline esistente.
        if let Some(paths) = self.web.poll(ctx, &mut self.settings) {
            if !paths.is_empty() {
                self.receive_paths(paths);
            }
        }
        if let Some(rx) = &self.integration_rx {
            match rx.try_recv() {
                Ok((installed, result)) => {
                    self.integration_rx = None;
                    self.integration_installed = installed;
                    self.integration_message = Some(
                        result.unwrap_or_else(|error| format!("Operazione non riuscita: {error}")),
                    );
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.integration_rx = None;
                    self.integration_message =
                        Some("Operazione interrotta inaspettatamente.".into());
                }
                _ => {}
            }
        }
        if let Some(rx) = &self.dialog_rx {
            match rx.try_recv() {
                Ok(paths) => {
                    self.dialog_rx = None;
                    if let Some(paths) = paths {
                        self.receive_paths(paths);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.dialog_rx = None;
                }
                _ => {}
            }
        }
        if let Some(rx) = &self.dest_folder_rx {
            match rx.try_recv() {
                Ok(Some(path)) => {
                    self.dest_folder_rx = None;
                    self.settings.download_dir = Some(path);
                }
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.dest_folder_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        // Un numero limitato di upload per frame evita di bloccare il rendering.
        for _ in 0..12 {
            let event = self.import_rx.as_ref().map(|rx| rx.try_recv());
            match event {
                Some(Ok(ImportEvent::Image(imported))) => {
                    let size = [
                        imported.preview.width() as usize,
                        imported.preview.height() as usize,
                    ];
                    let image =
                        egui::ColorImage::from_rgba_unmultiplied(size, imported.preview.as_raw());
                    let texture = ctx.load_texture(
                        imported.source.path.to_string_lossy(),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    self.rows.push(Row {
                        source: imported.source,
                        texture,
                        status: Status::Ready,
                        replaced: false,
                        selected: false,
                    });
                }
                Some(Ok(ImportEvent::Error(error))) => self.message(error),
                Some(Ok(ImportEvent::Finished)) => {
                    self.import_rx = None;
                    break;
                }
                Some(Err(mpsc::TryRecvError::Disconnected)) => {
                    self.import_rx = None;
                    self.message("Importazione interrotta inaspettatamente.".into());
                    break;
                }
                _ => break,
            }
        }
        loop {
            let event = self.work_rx.as_ref().map(|rx| rx.try_recv());
            match event {
                Some(Ok(CompressionEvent::Started(index))) => {
                    if let Some(row) = self.rows.get_mut(index) {
                        row.status = Status::Working;
                        let name = row
                            .source
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| row.source.path.display().to_string());
                        self.live.current_file = Some(name);
                    }
                }
                Some(Ok(CompressionEvent::Completed(index, result))) => {
                    self.completed += 1;
                    self.mascot.on_photo_completed();
                    if let Some(row) = self.rows.get_mut(index) {
                        let name = row
                            .source
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| row.source.path.display().to_string());
                        row.status = match result {
                            Ok(result) => {
                                self.live.input += result.input_bytes;
                                self.live.output += result.output_bytes;
                                self.live.succeeded += 1;
                                self.live.last_completed =
                                    Some((name, result.input_bytes, result.output_bytes));
                                row.replaced = self.run_destination == Destination::Replace;
                                Status::Done(result)
                            }
                            Err(error) => {
                                self.live.failed += 1;
                                Status::Error(error)
                            }
                        };
                    }
                }
                Some(Ok(CompressionEvent::Finished { cancelled })) => {
                    self.work_rx = None;
                    self.work_started = None;
                    self.mascot.finish();
                    self.finish_summary(cancelled);
                    break;
                }
                Some(Err(mpsc::TryRecvError::Disconnected)) => {
                    self.work_rx = None;
                    self.work_started = None;
                    self.mascot.finish();
                    self.message("Elaborazione interrotta inaspettatamente.".into());
                    self.finish_summary(true);
                    break;
                }
                _ => break,
            }
        }
        if self
            .save_due
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.save_due = None;
            self.settings_error = self
                .settings
                .save()
                .err()
                .map(|err| format!("Salvataggio impostazioni: {err:#}"));
        }
        if self.busy() || self.web.has_pending_previews() || self.save_due.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        self.mascot.update(ctx);
        if self.close_after_work && self.work_rx.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Cartella più interna che contiene tutti gli output riusciti: è la
    /// destinazione più utile da aprire nel file manager dopo la conversione.
    fn output_dir(&self) -> Option<PathBuf> {
        let mut done = self.rows.iter().filter_map(|row| match &row.status {
            Status::Done(result) => result.path.parent(),
            _ => None,
        });
        let mut common = done.next()?.to_path_buf();
        for dir in done {
            common = common_ancestor(&common, dir);
        }
        Some(common)
    }

    fn finish_summary(&mut self, cancelled: bool) {
        let mut summary = Summary {
            cancelled,
            ..Default::default()
        };
        for (index, row) in self.rows.iter().enumerate() {
            if !self.run_indices.is_empty() && !self.run_indices.contains(&index) {
                continue;
            }
            match &row.status {
                Status::Done(result) => {
                    summary.input += result.input_bytes;
                    summary.output += result.output_bytes;
                    summary.succeeded += 1;
                    summary.retained += usize::from(result.original_retained);
                }
                Status::Error(_) => summary.failed += 1,
                _ => {}
            }
        }
        self.summary = Some(summary);
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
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
        let show_compress_body = compress_on || self.settings.convert_format || self.settings.resize;
        theme::toggle_card(
            ui,
            "02",
            t.card_compress_title,
            &mut self.settings.compression,
            show_compress_body,
            |ui| {
                if compress_on {
                    ui.horizontal(|ui| {
                        ui.label(
                            if self.settings.convert_format
                                && self.settings.format == OutputFormat::Png
                            {
                                t.compression_level
                            } else {
                                t.quality_label
                            },
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{} / 100", self.settings.quality))
                                    .strong()
                                    .color(theme::ACCENT),
                            );
                        });
                    });
                    ui.spacing_mut().slider_width = ui.available_width();
                    ui.add_enabled(
                        !self.settings.convert_format
                            || !matches!(
                                self.settings.format,
                                OutputFormat::Bmp | OutputFormat::Tiff | OutputFormat::Gif
                            ),
                        egui::Slider::new(&mut self.settings.quality, 0..=100).show_value(false),
                    );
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
                    ui.checkbox(&mut self.settings.skip_if_larger, t.skip_if_larger)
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
                                egui::Button::new(label)
                                    .selected(self.settings.resize_edge == edge),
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
                ui.label(
                    RichText::new(t.resize_hint)
                        .small()
                        .color(theme::MUTED),
                );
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
                            egui::Button::new(text).selected(self.settings.destination == destination),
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
                    .color(if self.settings.destination == Destination::Replace {
                        theme::WARNING
                    } else {
                        theme::MUTED
                    }),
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
            ui.colored_label(Color32::LIGHT_RED, error);
        }
    }

    fn table(&mut self, ui: &mut egui::Ui) {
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

        let query = self.filter.trim().to_ascii_lowercase();
        let visible: Vec<usize> = if query.is_empty() {
            (0..self.rows.len()).collect()
        } else {
            self.rows
                .iter()
                .enumerate()
                .filter_map(|(index, row)| {
                    let path_match = row
                        .source
                        .path
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .contains(&query);
                    let format_match = row.source.format.to_ascii_lowercase().contains(&query);
                    (path_match || format_match).then_some(index)
                })
                .collect()
        };

        if editable && !self.rows.is_empty() {
            let select_all_shortcut = !ui.ctx().wants_keyboard_input()
                && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::A));
            if select_all_shortcut {
                let all_selected = self.rows.iter().all(|r| r.selected);
                toggle_all = Some(!all_selected);
            }

            let delete_shortcut = !ui.ctx().wants_keyboard_input()
                && ui.input(|i| {
                    i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace)
                });
            if delete_shortcut && self.rows.iter().any(|r| r.selected) {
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
        TableBuilder::new(ui)
            .striped(true)
            // Colonne fisse: la colonna del nome assorbe lo spazio in più e
            // la tabella riempie la finestra senza mai uscirne. Contenuto
            // centrato in verticale dentro righe compatte.
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(34.0))
            .column(Column::exact(68.0))
            .column(Column::remainder().at_least(130.0))
            .column(Column::initial(68.0))
            .column(Column::initial(85.0))
            .column(Column::initial(85.0))
            .column(Column::initial(112.0))
            .column(Column::exact(76.0))
            .header(36.0, |mut header| {
                header.col(|ui| {
                    let all_selected =
                        !visible.is_empty() && visible.iter().all(|&i| self.rows[i].selected);
                    let mut checked = all_selected;
                    if ui
                        .add_enabled(
                            editable && !visible.is_empty(),
                            egui::Checkbox::without_text(&mut checked),
                        )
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
                                    egui::Button::new(RichText::new(label).small().strong().color(color))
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
                        if ui
                            .add_enabled(editable, egui::Checkbox::without_text(&mut checked))
                            .changed()
                        {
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
                                ui.label(format!(
                                    "Peso esatto: {} byte ({})",
                                    row.source.bytes,
                                    format_bytes(row.source.bytes)
                                ));
                                ui.label(format!(
                                    "{} × {} px • {}",
                                    row.source.dimensions[0],
                                    row.source.dimensions[1],
                                    row.source.format
                                ));
                                if row.replaced {
                                    ui.colored_label(Color32::YELLOW, t.replaced_preview_note);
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
                        ui.label(RichText::new(&row.source.format).small().color(theme::BLUE));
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
                                    theme::ACCENT
                                } else {
                                    theme::WARNING
                                };
                                ui.colored_label(color, format!("{:.1}%", result.saved_percent()));
                                ui.label(
                                    RichText::new(format_savings(result.saved_bytes())).small(),
                                );
                                if let Some(warning) = &result.warning {
                                    ui.colored_label(Color32::YELLOW, t.status_warning)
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
                                        RichText::new("📁").size(12.0).color(theme::BLUE),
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
                    for idx in start..=end {
                        if let Some(r) = self.rows.get_mut(idx) {
                            r.selected = new_val;
                        }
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
            for &index in &visible {
                self.rows[index].selected = all_state;
            }
            self.last_selected = None;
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

    fn preferences_popup(&mut self, ctx: &egui::Context) {
        let t = i18n::get(self.settings.language);
        let mut open = self.show_preferences;
        egui::Window::new(t.prefs_title)
            .id(egui::Id::new("app_preferences"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(500.0)
            .show(ctx, |ui| {
                theme::card(ui, "01", t.prefs_language_title, |ui| {
                    egui::ComboBox::from_id_salt("language_select")
                        .selected_text(self.settings.language.label())
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for lang in Language::ALL {
                                ui.selectable_value(&mut self.settings.language, lang, lang.label());
                            }
                        });
                    ui.label(
                        RichText::new(t.prefs_language_hint)
                            .small()
                            .color(theme::MUTED),
                    );
                });

                theme::card(ui, "02", t.prefs_updates_title, |ui| {
                    ui.checkbox(&mut self.settings.check_updates, t.prefs_check_updates);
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
                                    RichText::new(t.prefs_checking)
                                        .small()
                                        .color(theme::MUTED),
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
                            theme::ACCENT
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
        self.show_preferences = open;
    }

    fn popups(&mut self, ctx: &egui::Context) {
        self.web.show(ctx, &mut self.settings);
        if self.show_preferences {
            self.preferences_popup(ctx);
        }
        let t = i18n::get(self.settings.language);
        if self.confirm_close {
            egui::Modal::new(egui::Id::new("close_prompt")).show(ctx, |ui| {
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
            egui::Modal::new(egui::Id::new("folder_prompt")).show(ctx, |ui| {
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
            egui::Modal::new(egui::Id::new("replace_prompt")).show(ctx, |ui| {
                ui.heading(t.replace_prompt_title);
                ui.label(format!("{count} {}", t.images_word));
                ui.label(t.replace_prompt_note);
                ui.horizontal(|ui| {
                    if ui.button(t.cancel).clicked() {
                        self.confirm_replace = false;
                    }
                    if ui
                        .button(RichText::new(t.replace_prompt_confirm).color(Color32::LIGHT_RED))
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

    fn change_integration(&mut self, install: bool) {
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

    fn handle_window_events(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) && self.work_rx.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = !self.close_after_work;
        }
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            if self.confirm_replace {
                self.confirm_replace = false;
            } else if self.confirm_close {
                self.confirm_close = false;
            } else if !self.pending_folders.is_empty() {
                self.pending_folders.pop_front();
            } else if self.show_messages {
                self.show_messages = false;
            } else if self.show_preferences {
                self.show_preferences = false;
            } else if self.web.open && !self.web.active() {
                self.web.open = false;
            } else if !ctx.wants_keyboard_input() && self.rows.iter().any(|r| r.selected) {
                for r in &mut self.rows {
                    r.selected = false;
                }
                self.last_selected = None;
            }
        }
        let dropped: Vec<_> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            if self.busy() || !self.pending_folders.is_empty() || self.confirm_replace {
                self.message(
                    "Attendi il completamento dell'operazione prima di aggiungere file.".into(),
                );
            } else {
                self.receive_paths(dropped);
            }
        }
    }

    fn toolbar(&mut self, ctx: &egui::Context, blocked: bool) {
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

    fn live_conversion_panel(&mut self, ui: &mut egui::Ui) {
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
                (t.live_completed, theme::ACCENT)
            } else if self.mascot.is_shrinking() {
                (t.live_photo_shrunk, theme::ACCENT)
            } else {
                (t.live_compressing, theme::BLUE)
            };
            ui.label(RichText::new(phase_text).size(16.0).strong().color(phase_color));
            if let Some(current) = &self.live.current_file {
                ui.add(
                    egui::Label::new(RichText::new(current).small().color(theme::MUTED))
                        .truncate(),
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
                            format!("{} {remaining_count} {}", t.live_left_many_prefix, t.images_word)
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
                let fill_rect =
                    egui::Rect::from_min_size(rect.min, Vec2::new(fill_w.min(rect.width()), bar_height));
                painter.rect_filled(fill_rect, radius, theme::ACCENT);
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if let Some(started) = self.work_started {
                    let elapsed = started.elapsed().as_secs_f64();
                    let elapsed_label = format!("{} {}", t.live_elapsed_prefix, format_eta(elapsed));
                    ui.label(RichText::new(elapsed_label).small().color(theme::MUTED));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if done > 0 && done < total {
                            let remaining_secs =
                                (elapsed / done as f64) * (total - done) as f64;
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
                    theme::ACCENT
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
                    theme::ACCENT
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

    fn status_bar(&mut self, ctx: &egui::Context, blocked: bool) {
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
                        let selected_count = self.rows.iter().filter(|r| r.selected).count();
                        let can_run = !blocked
                            && !self.rows.is_empty()
                            && !replaced
                            && valid;
                        let run_shortcut = can_run
                            && !ctx.wants_keyboard_input()
                            && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
                        let action_label = self.settings.action_label(self.settings.language);
                        let label = if selected_count > 0 {
                            format!("{action_label} ({selected_count})")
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
                                    let selected_bytes: u64 = self
                                        .rows
                                        .iter()
                                        .filter(|row| row.selected)
                                        .map(|row| row.source.bytes)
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
                                        self.rows.len(),
                                        t.images_word,
                                        format_bytes(
                                            self.rows.iter().map(|row| row.source.bytes).sum()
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
                                    theme::ACCENT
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

    fn central_panel(&mut self, ctx: &egui::Context, blocked: bool) {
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
                    let selected_count = self.rows.iter().filter(|r| r.selected).count();
                    if selected_count > 0 {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(format!("{selected_count} {}", t.selected_suffix))
                                .small()
                                .color(theme::ACCENT)
                                .strong(),
                        );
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
                            for r in &mut self.rows {
                                r.selected = false;
                            }
                            self.last_selected = None;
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
                            for r in &mut self.rows {
                                r.selected = true;
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} {}", self.rows.len(), t.files_word))
                                .small()
                                .color(theme::BLUE),
                        );
                        if !self.rows.is_empty() {
                            if !self.filter.is_empty()
                                && ui
                                    .small_button("×")
                                    .on_hover_text(t.clear_filter)
                                    .clicked()
                            {
                                self.filter.clear();
                            }
                            ui.add(
                                theme::text_input(&mut self.filter)
                                    .hint_text(t.filter_hint)
                                    .desired_width(190.0),
                            );
                        }
                    });
                });
                ui.label(RichText::new(t.drag_hint).small().color(theme::MUTED));
                ui.add_space(theme::GAP);
                if self.rows.is_empty() {
                    self.empty_state(ui, blocked);
                } else {
                    self.table(ui);
                }
            });
    }

    fn empty_state(&mut self, ui: &mut egui::Ui, blocked: bool) {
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
                        RichText::new("JPEG · PNG · WebP · BMP · GIF · TIFF")
                            .small()
                            .color(theme::BLUE),
                    );
                });
            });
    }

    fn drop_overlay(&self, ctx: &egui::Context, blocked: bool) {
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

impl eframe::App for CompressorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let before = self.settings.clone();
        self.poll(ctx);
        self.handle_window_events(ctx);
        let blocked = self.busy()
            || !self.pending_folders.is_empty()
            || self.confirm_replace
            || self.close_after_work;
        self.toolbar(ctx, blocked);
        self.status_bar(ctx, blocked);
        let show_live_panel = self.work_rx.is_some() || self.mascot.is_active();
        egui::SidePanel::right("settings")
            .exact_width(340.0)
            .resizable(false)
            .frame(theme::panel_frame())
            .show(ctx, |ui| {
                if show_live_panel {
                    egui::ScrollArea::vertical().show(ui, |ui| self.live_conversion_panel(ui));
                } else {
                    ui.add_enabled_ui(!blocked, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| self.settings_panel(ui));
                    });
                }
            });
        self.central_panel(ctx, blocked);
        self.popups(ctx);
        // Il confronto dopo i popup copre anche le modifiche alle preferenze
        // fatte dalla finestra di importazione dal web.
        if before != self.settings {
            self.save_due = Some(Instant::now() + Duration::from_millis(400));
            ctx.request_repaint_after(Duration::from_millis(400));
        }
        #[cfg(target_os = "macos")]
        if !blocked
            && !self.show_preferences
            && !self.show_messages
            && !self.confirm_close
            && self.updater.show(ctx, &mut self.settings)
        {
            self.save_due = Some(Instant::now() + Duration::from_millis(400));
            ctx.request_repaint_after(Duration::from_millis(400));
        }
        self.drop_overlay(ctx, blocked);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.cancel.store(true, Ordering::Relaxed);
        if self.save_due.is_some() {
            let _ = self.settings.save();
        }
    }
}

/// Altezza di una riga della tabella: l'anteprima viene ridotta a 56 px dal
/// lato maggiore senza mai ingrandirla, sotto sta l'etichetta delle
/// dimensioni e il resto delle colonne fissa un minimo (nome su due righe).
fn preview_row_height(row: &Row) -> f32 {
    let [width, height] = row.source.dimensions;
    let factor = 1.0_f32
        .min(56.0 / width.max(1) as f32)
        .min(56.0 / height.max(1) as f32);
    (height as f32 * factor + 3.0 + 15.0).max(48.0)
}

/// Antenato comune più profondo tra due percorsi, confrontati per componente.
fn common_ancestor(a: &Path, b: &Path) -> PathBuf {
    a.components()
        .zip(b.components())
        .take_while(|(left, right)| left == right)
        .map(|(part, _)| part)
        .collect()
}

fn format_eta(seconds: f64) -> String {
    let secs = seconds.ceil().max(1.0) as u64;
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::App;

    #[test]
    fn interface_renders_at_minimum_and_default_sizes() {
        for (size, format) in [Vec2::new(1040.0, 680.0), Vec2::new(1280.0, 860.0)]
            .into_iter()
            .flat_map(|size| {
                [
                    None,
                    Some(OutputFormat::Jpeg),
                    Some(OutputFormat::Gif),
                    Some(OutputFormat::Avif),
                ]
                .map(|format| (size, format))
            })
        {
            let ctx = egui::Context::default();
            let cc = eframe::CreationContext::_new_kittest(ctx.clone());
            let mut app = CompressorApp::new(&cc, Vec::new());
            app.settings = Settings::default();
            if let Some(format) = format {
                app.settings.convert_format = true;
                app.settings.format = format;
            }
            let mut frame = eframe::Frame::_new_kittest();
            let mut version_visible = false;
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ctx| app.update(ctx, &mut frame),
                );
                assert!(!output.shapes.is_empty());
                // I comandi principali devono rimanere dentro la finestra.
                for shape in output.shapes {
                    if let egui::Shape::Text(text) = shape.shape {
                        if text.galley.job.text == env!("CARGO_PKG_VERSION") {
                            version_visible = true;
                            assert!(
                                text.pos.x >= 0.0 && text.pos.x + text.galley.size().x <= size.x
                            );
                        }
                        if [
                            "+ Immagini",
                            "+ Cartella",
                            "+ Da web",
                            "Menu di sistema",
                            "Comprimi immagini",
                            "Comprimi e converti",
                            "Converti immagini",
                            "Ridimensiona immagini",
                            "Comprimi",
                            "Converti formato",
                        ]
                        .contains(&text.galley.job.text.as_str())
                        {
                            assert!(
                                text.pos.x >= 0.0 && text.pos.x + text.galley.size().x <= size.x
                            );
                        }
                    }
                }
            }
            assert!(version_visible);
        }
    }

    #[test]
    fn inactive_operation_controls_are_hidden() {
        for compression in [false, true] {
            for convert_format in [false, true] {
                for resize in [false, true] {
                    let ctx = egui::Context::default();
                    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
                    let mut app = CompressorApp::new(&cc, Vec::new());
                    app.settings = Settings {
                        compression,
                        convert_format,
                        resize,
                        format: OutputFormat::Avif,
                        language: Language::It,
                        ..Default::default()
                    };
                    for _ in 0..3 {
                        let output = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    Vec2::new(360.0, 2000.0),
                                )),
                                ..Default::default()
                            },
                            |ctx| {
                                egui::CentralPanel::default().show(ctx, |ui| {
                                    app.settings_panel(ui);
                                });
                            },
                        );
                        let labels: Vec<_> = output
                            .shapes
                            .into_iter()
                            .filter_map(|shape| {
                                if let egui::Shape::Text(text) = shape.shape {
                                    Some(text.galley.job.text.clone())
                                } else {
                                    None
                                }
                            })
                            .collect();
                        assert_eq!(labels.iter().any(|label| label == "AVIF"), convert_format);
                        assert_eq!(labels.iter().any(|label| label == "Qualità"), compression);
                        assert_eq!(labels.iter().any(|label| label == "Lato lungo"), resize);
                        assert!(labels.iter().any(|label| label == "Comprimi"));
                        assert!(labels.iter().any(|label| label == "Converti formato"));
                        let has_op = compression || convert_format || resize;
                        assert_eq!(
                            labels.iter().any(|label| label == "Cartella separata"),
                            has_op
                        );
                        assert_eq!(
                            labels.iter().any(|label| label == "Accanto agli originali"),
                            has_op
                        );
                        assert_eq!(
                            labels.iter().any(|label| label == "Sostituisci gli originali"),
                            has_op
                        );
                        assert_eq!(
                            labels.iter().any(|label| label == "Scegli cartella…"),
                            !has_op
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn suffix_field_follows_destination_choice() {
        // La cartella separata si chiama da sola e la sostituzione non usa
        // suffissi: il campo esiste solo accanto agli originali.
        for (destination, expected) in [
            (Destination::SiblingFolder, None),
            (Destination::SameFolder, Some("Suffisso file")),
            (Destination::Replace, None),
        ] {
            let ctx = egui::Context::default();
            let cc = eframe::CreationContext::_new_kittest(ctx.clone());
            let mut app = CompressorApp::new(&cc, Vec::new());
            app.settings = Settings {
                language: Language::It,
                destination,
                ..Settings::default()
            };
            let mut labels: Vec<String> = Vec::new();
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(360.0, 2000.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| app.settings_panel(ui));
                    },
                );
                labels = output
                    .shapes
                    .into_iter()
                    .filter_map(|shape| {
                        if let egui::Shape::Text(text) = shape.shape {
                            Some(text.galley.job.text.clone())
                        } else {
                            None
                        }
                    })
                    .collect();
            }
            match expected {
                Some(expected_label) => assert!(
                    labels.iter().any(|label| label == expected_label),
                    "manca «{expected_label}» con {destination:?}"
                ),
                // Senza campo, nemmeno il valore del suffisso deve comparire
                // nel pannello (la descrizione cita solo «_converted»).
                None => {
                    assert!(!labels.iter().any(|label| label == "Suffisso file"));
                    assert!(
                        !labels.iter().any(|label| label.contains("compressed")),
                        "il suffisso è ancora visibile: {labels:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn startup_folder_shows_recursion_choice_without_compressing() {
        let dir = tempfile::tempdir().unwrap();
        let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        let app = CompressorApp::new(&cc, vec![dir.path().to_owned()]);
        assert_eq!(app.pending_folders.len(), 1);
        assert!(app.work_rx.is_none());
        assert!(app.import_rx.is_none());
    }

    #[test]
    fn common_ancestor_picks_deepest_shared_folder() {
        assert_eq!(
            common_ancestor(Path::new("/a/b/c"), Path::new("/a/b/d")),
            PathBuf::from("/a/b")
        );
        assert_eq!(
            common_ancestor(Path::new("/a/b"), Path::new("/c")),
            PathBuf::from("/")
        );
    }

    // Con il puntatore fermo su una riga le icone restano identiche e nessuna
    // riga sparisce: regressione per lo sfarfallio della prima versione hover.
    // La colonna delle azioni deve anche restare dentro il pannello.
    #[test]
    fn row_action_icons_are_always_visible_and_stable() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.settings = Settings {
            language: Language::It,
            ..Settings::default()
        };
        // Panoramica, quadrata e verticale: le righe si adattano a ciascuna.
        for (n, dimensions) in [(300, 70), (64, 64), (100, 200)].into_iter().enumerate() {
            let texture = ctx.load_texture(
                format!("test-preview-{n}"),
                egui::ColorImage::new([1, 1], egui::Color32::BLACK),
                Default::default(),
            );
            app.rows.push(Row {
                source: Source {
                    path: PathBuf::from(format!("/tmp/foto/a{n}.png")),
                    root: PathBuf::from("/tmp/foto"),
                    bytes: 10,
                    modified: None,
                    format: "Png".into(),
                    dimensions: [dimensions.0, dimensions.1],
                },
                texture,
                status: Status::Ready,
                replaced: false,
                selected: false,
            });
        }
        // Il pannello centrale finisce dove inizia quello impostazioni.
        let central_right = 1280.0 - 340.0;
        let mut frame = eframe::Frame::_new_kittest();
        let pointer = egui::pos2(400.0, 250.0);
        let mut previous_waiting: Option<Vec<f32>> = None;
        for iteration in 0..6 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1280.0, 860.0),
                    )),
                    events: vec![egui::Event::PointerMoved(pointer)],
                    ..Default::default()
                },
                |ctx| app.update(ctx, &mut frame),
            );
            let mut icons = 0;
            let mut waiting: Vec<f32> = Vec::new();
            for shape in &output.shapes {
                if let egui::Shape::Text(text) = &shape.shape {
                    if text.galley.job.text.contains('🗑') || text.galley.job.text.contains('📁')
                    {
                        icons += 1;
                        assert!(
                            text.pos.x + text.galley.size().x <= central_right + 1.0,
                            "colonna delle azioni tagliata: {:?}",
                            text.pos
                        );
                    }
                    if text.galley.job.text == "In attesa" {
                        waiting.push(text.pos.y);
                    }
                }
            }
            // Due icone per ciascuna delle tre righe, ogni frame.
            assert_eq!(icons, 6, "frame {iteration}: icone mancanti o in eccesso");
            // Le righe non cambiano posizione e non spariscono.
            assert_eq!(waiting.len(), 3, "frame {iteration}: righe {waiting:?}");
            if let Some(previous) = &previous_waiting {
                assert_eq!(&waiting, previous, "frame {iteration}: righe instabili");
            }
            previous_waiting = Some(waiting);
            assert_eq!(app.rows.len(), 3);
        }
        // Righe compatte: il passo tra due righe resta sotto i 90 px, anche
        // per la riga alta (immagine verticale).
        let spacing = previous_waiting.unwrap();
        assert!(
            spacing.windows(2).all(|pair| pair[1] - pair[0] < 90.0),
            "righe troppo alte: {spacing:?}"
        );
    }

    #[test]
    fn row_height_follows_the_real_preview_shape() {
        let ctx = egui::Context::default();
        let texture = ctx.load_texture(
            "test-preview-shape",
            egui::ColorImage::new([1, 1], egui::Color32::BLACK),
            Default::default(),
        );
        let row = |dimensions| Row {
            source: Source {
                path: PathBuf::from("/tmp/a.png"),
                root: PathBuf::from("/tmp"),
                bytes: 1,
                modified: None,
                format: "Png".into(),
                dimensions,
            },
            texture: texture.clone(),
            status: Status::Ready,
            replaced: false,
            selected: false,
        };
        // La firma panoramica non spreca l'altezza di un'immagine quadrata.
        assert_eq!(preview_row_height(&row([300, 70])), 48.0);
        assert_eq!(preview_row_height(&row([64, 64])), 74.0);
        assert_eq!(preview_row_height(&row([100, 200])), 74.0);
        // Immagine piccola: mai ingrandita, minimo dato dalle altre colonne.
        assert_eq!(preview_row_height(&row([20, 10])), 48.0);
    }

    #[test]
    fn summary_offers_to_open_the_folder_of_completed_outputs() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.settings = Settings {
            language: Language::It,
            ..Settings::default()
        };
        let texture = ctx.load_texture(
            "test-preview",
            egui::ColorImage::new([1, 1], egui::Color32::BLACK),
            Default::default(),
        );
        app.rows.push(Row {
            source: Source {
                path: PathBuf::from("/tmp/foto/vacanze/a.jpg"),
                root: PathBuf::from("/tmp/foto"),
                bytes: 10,
                modified: None,
                format: "Jpeg".into(),
                dimensions: [1920, 1080],
            },
            texture,
            status: Status::Done(CompressionResult {
                path: PathBuf::from("/tmp/foto/compresso/a.webp"),
                input_bytes: 10,
                output_bytes: 5,
                warning: None,
                original_retained: false,
            }),
            replaced: false,
            selected: false,
        });
        app.summary = Some(Summary {
            input: 10,
            output: 5,
            succeeded: 1,
            ..Default::default()
        });
        assert_eq!(
            app.output_dir().as_deref(),
            Some(Path::new("/tmp/foto/compresso"))
        );
        let mut frame = eframe::Frame::_new_kittest();
        let mut button_visible = false;
        let mut action_visible = false;
        let mut dimensions_visible = false;
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1280.0, 860.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.update(ctx, &mut frame),
            );
            for shape in output.shapes {
                if let egui::Shape::Text(text) = shape.shape {
                    if text.galley.job.text == "Apri cartella dei risultati" {
                        button_visible = true;
                    }
                    if text.galley.job.text == "Comprimi immagini" {
                        action_visible = true;
                    }
                    if text.galley.job.text == "1920×1080" {
                        dimensions_visible = true;
                    }
                }
            }
        }
        assert!(button_visible, "manca il bottone per aprire la cartella");
        assert!(
            action_visible,
            "il bottone principale deve restare accanto a quello della cartella"
        );
        assert!(
            dimensions_visible,
            "mancano le dimensioni sotto la miniatura"
        );
    }

    #[test]
    fn web_dialog_renders_found_images() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.settings = Settings {
            language: Language::It,
            ..Settings::default()
        };
        app.web.open = true;
        app.web.push_item_for_tests(crate::web::WebImage {
            url: url::Url::parse("https://esempio.it/foto-1920x1080.jpg").unwrap(),
            alternate: None,
            page: url::Url::parse("https://esempio.it/").unwrap(),
            bytes: 230_000,
            dimensions: [1920, 1080],
            format: "Jpeg".into(),
            preview: None,
            folder: None,
        });
        let mut frame = eframe::Frame::_new_kittest();
        let mut labels: Vec<String> = Vec::new();
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1280.0, 860.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.update(ctx, &mut frame),
            );
            labels = output
                .shapes
                .into_iter()
                .filter_map(|shape| {
                    if let egui::Shape::Text(text) = shape.shape {
                        Some(text.galley.job.text.clone())
                    } else {
                        None
                    }
                })
                .collect();
        }
        for expected in [
            "Recupera da pagina web",
            "Seleziona tutte",
            "1920×1080",
            "esempio.it",
            "Scegli immagini (0)",
        ] {
            assert!(
                labels.iter().any(|label| label.contains(expected)),
                "manca «{expected}» in {labels:?}"
            );
        }
    }

    #[test]
    fn web_dialog_width_stays_bounded_across_frames() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.web.open = true;
        let mut frame = eframe::Frame::_new_kittest();
        let mut widths = Vec::new();
        for _ in 0..10 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1280.0, 860.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.update(ctx, &mut frame),
            );
            let max_width = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Rect(rect)
                        if rect.rect.width() >= 700.0 && rect.rect.width() < 1200.0 =>
                    {
                        Some(rect.rect.width())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max);
            widths.push(max_width);
        }
        let settled = *widths.last().unwrap();
        assert!(settled > 0.0 && settled <= 1000.0, "larghezze: {widths:?}");
        assert!(
            (widths[9] - widths[5]).abs() < 1.0,
            "la finestra continua ad allargarsi: {widths:?}"
        );
    }

    #[test]
    fn mass_selection_and_bulk_removal_removes_selected_rows() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.settings = Settings {
            language: Language::It,
            ..Settings::default()
        };
        for i in 0..5 {
            let texture = ctx.load_texture(
                format!("test-multi-{i}"),
                egui::ColorImage::new([1, 1], egui::Color32::BLACK),
                Default::default(),
            );
            app.rows.push(Row {
                source: Source {
                    path: PathBuf::from(format!("/tmp/img{i}.png")),
                    root: PathBuf::from("/tmp"),
                    bytes: 100,
                    modified: None,
                    format: "Png".into(),
                    dimensions: [100, 100],
                },
                texture,
                status: Status::Ready,
                replaced: false,
                selected: i == 1 || i == 3,
            });
        }
        let mut frame = eframe::Frame::_new_kittest();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 860.0),
                )),
                ..Default::default()
            },
            |ctx| app.update(ctx, &mut frame),
        );
        let labels: Vec<String> = output
            .shapes
            .into_iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = shape.shape {
                    Some(text.galley.job.text.clone())
                } else {
                    None
                }
            })
            .collect();
        assert!(labels.iter().any(|l| l.contains("2 selezionate")));
        assert!(labels.iter().any(|l| l.contains("Rimuovi selezionate (2)")));

        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 860.0),
                )),
                events: vec![egui::Event::Key {
                    key: egui::Key::Delete,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.update(ctx, &mut frame),
        );
        assert_eq!(app.rows.len(), 3);
        assert_eq!(app.rows[0].source.path, PathBuf::from("/tmp/img0.png"));
        assert_eq!(app.rows[1].source.path, PathBuf::from("/tmp/img2.png"));
        assert_eq!(app.rows[2].source.path, PathBuf::from("/tmp/img4.png"));
    }

    #[test]
    fn select_all_shortcut_toggles_selection_for_all_rows() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        for i in 0..3 {
            let texture = ctx.load_texture(
                format!("test-sel-{i}"),
                egui::ColorImage::new([1, 1], egui::Color32::BLACK),
                Default::default(),
            );
            app.rows.push(Row {
                source: Source {
                    path: PathBuf::from(format!("/tmp/img{i}.png")),
                    root: PathBuf::from("/tmp"),
                    bytes: 100,
                    modified: None,
                    format: "Png".into(),
                    dimensions: [100, 100],
                },
                texture,
                status: Status::Ready,
                replaced: false,
                selected: false,
            });
        }
        let mut frame = eframe::Frame::_new_kittest();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 860.0),
                )),
                modifiers: egui::Modifiers::COMMAND,
                events: vec![egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
                ..Default::default()
            },
            |ctx| app.update(ctx, &mut frame),
        );
        assert!(app.rows.iter().all(|r| r.selected));

        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 860.0),
                )),
                events: vec![egui::Event::Key {
                    key: egui::Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.update(ctx, &mut frame),
        );
        assert!(app.rows.is_empty());
    }

    #[test]
    fn preferences_popup_renders_language_updates_and_context_menu() {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.settings.language = Language::En;
        app.show_preferences = true;
        let mut frame = eframe::Frame::_new_kittest();
        let mut labels = Vec::new();
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1280.0, 860.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.update(ctx, &mut frame),
            );
            labels = output
                .shapes
                .into_iter()
                .filter_map(|shape| {
                    if let egui::Shape::Text(text) = shape.shape {
                        Some(text.galley.job.text.clone())
                    } else {
                        None
                    }
                })
                .collect();
        }
        for expected in [
            "App preferences",
            "Interface language",
            "English",
            "Check for updates on startup",
            "System context menu",
        ] {
            assert!(
                labels.iter().any(|l| l == expected),
                "missing '{expected}' in {labels:?}"
            );
        }
    }
}
