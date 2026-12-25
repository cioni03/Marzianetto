use crate::{
    compressor::{self, CompressionEvent},
    i18n,
    importer::{self, ImportEvent},
    integration,
    mascot::{IdleMascot, MascotPlayer},
    model::{
        format_bytes, format_label, format_savings, savings_percent, CompressionResult, Source,
    },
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

mod layout;
mod live;
mod popups;
mod settings_panel;
mod table;
#[cfg(test)]
mod tests;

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
            image::load_from_memory(include_bytes!("../../packaging/assets/marzianetto.png"))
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
                Some(i18n::fill(
                    i18n::tr().settings_not_loaded,
                    &[&format!("{err:#}")],
                )),
            ),
        };
        i18n::set_current(settings.language);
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

    /// Una finestra copre la lista: le scorciatoie da tastiera non devono
    /// agire su ciò che sta dietro (es. rimuovere righe durante una conferma).
    fn dialog_open(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.updater.prompting() {
            return true;
        }
        self.confirm_replace
            || self.confirm_close
            || self.show_messages
            || self.show_preferences
            || self.web.open
            || !self.pending_folders.is_empty()
    }

    fn remove_selected(&mut self) {
        let removed: HashSet<usize> = self.selected_indices().into_iter().collect();
        let mut index = 0;
        self.rows.retain(|_| {
            index += 1;
            !removed.contains(&(index - 1))
        });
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
                i18n::tr().choose_folder
            } else {
                i18n::tr().choose_images
            });
            let paths = if folder {
                dialog.pick_folder().map(|path| vec![path])
            } else {
                dialog
                    .add_filter(i18n::tr().images_word, importer::EXTENSIONS)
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
                .set_title(i18n::tr().pick_destination)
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

    /// Righe mostrate con il filtro attuale. Ogni azione collettiva parte da
    /// qui: ciò che il filtro nasconde non va mai elaborato né rimosso.
    fn visible_indices(&self) -> Vec<usize> {
        let query = self.filter.trim().to_lowercase();
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                query.is_empty()
                    || row
                        .source
                        .path
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&query)
                    || row.source.format.to_lowercase().contains(&query)
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn selected_indices(&self) -> Vec<usize> {
        let mut indices = self.visible_indices();
        indices.retain(|&index| self.rows[index].selected);
        indices
    }

    /// Le righe selezionate, oppure tutte quelle visibili.
    fn target_indices(&self) -> Vec<usize> {
        let selected = self.selected_indices();
        if selected.is_empty() {
            self.visible_indices()
        } else {
            selected
        }
    }

    fn select_visible(&mut self, selected: bool) {
        for index in self.visible_indices() {
            self.rows[index].selected = selected;
        }
        self.last_selected = None;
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
                        result.unwrap_or_else(|error| i18n::fill(i18n::tr().op_failed, &[&error])),
                    );
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.integration_rx = None;
                    self.integration_message = Some(i18n::tr().op_interrupted.into());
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
                    self.message(i18n::tr().import_interrupted.into());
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
                    self.message(i18n::tr().processing_interrupted.into());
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
                .map(|err| i18n::fill(i18n::tr().settings_not_saved, &[&format!("{err:#}")]));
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
                self.message(i18n::tr().drop_busy.into());
            } else {
                self.receive_paths(dropped);
            }
        }
    }
}

impl eframe::App for CompressorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let before = self.settings.clone();
        // Le operazioni in background usano la stessa lingua dell'interfaccia.
        i18n::set_current(self.settings.language);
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

/// Antenato comune più profondo tra due percorsi, confrontati per componente.
fn common_ancestor(a: &Path, b: &Path) -> PathBuf {
    a.components()
        .zip(b.components())
        .take_while(|(left, right)| left == right)
        .map(|(part, _)| part)
        .collect()
}
