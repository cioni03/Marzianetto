use crate::{compressor::guarded, i18n, model::Source};
use anyhow::{bail, Context, Result};
use image::ImageReader;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::SyncSender,
    },
};
use walkdir::WalkDir;

pub struct ImportedImage {
    pub source: Source,
    pub preview: image::RgbaImage,
}

pub enum ImportEvent {
    Image(ImportedImage),
    Error(String),
    Finished,
}

/// Estensioni accettate in ingresso. HEIC dipende dal decoder di macOS.
pub const EXTENSIONS: &[&str] = &[
    "jpg",
    "jpeg",
    "png",
    "webp",
    "bmp",
    "gif",
    "tif",
    "tiff",
    #[cfg(target_os = "macos")]
    "heic",
    #[cfg(target_os = "macos")]
    "heif",
];

/// Su Windows `canonicalize` restituisce «\\?\C:\…», una forma che Esplora file
/// non apre e che nella tabella è illeggibile: qui torna quella consueta.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    path.to_str()
        .and_then(plain_windows_path)
        .map_or(path.clone(), PathBuf::from)
}

fn plain_windows_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        return Some(format!(r"\\{share}"));
    }
    // Solo i percorsi con lettera di unità: i volumi senza lettera esistono
    // unicamente nella forma estesa.
    let mut start = rest.chars();
    (start.next()?.is_ascii_alphabetic() && start.next() == Some(':')).then(|| rest.to_owned())
}

pub fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Decodifica e miniature fuori dal thread UI, in parallelo. Non segue link simbolici.
pub fn import(
    paths: Vec<PathBuf>,
    recursive: bool,
    known: HashSet<PathBuf>,
    tx: SyncSender<ImportEvent>,
) {
    let mut seen = known;
    let mut targets: Vec<(PathBuf, PathBuf)> = Vec::new();
    for path in paths {
        let canonical = match path.canonicalize() {
            Ok(path) => without_verbatim_prefix(path),
            Err(err) => {
                if tx
                    .send(ImportEvent::Error(format!("{}: {err}", path.display())))
                    .is_err()
                {
                    return;
                }
                continue;
            }
        };
        if canonical.is_dir() {
            let depth = if recursive { usize::MAX } else { 1 };
            for entry in WalkDir::new(&canonical)
                .follow_links(false)
                .max_depth(depth)
                .sort_by_file_name()
            {
                match entry {
                    Ok(entry) if entry.file_type().is_file() && supported(entry.path()) => {
                        let entry_path = entry.into_path();
                        if seen.insert(entry_path.clone()) {
                            targets.push((entry_path, canonical.clone()));
                        }
                    }
                    Err(err) if tx.send(ImportEvent::Error(err.to_string())).is_err() => {
                        return;
                    }
                    _ => {}
                }
            }
        } else if supported(&canonical) {
            if let Some(root) = canonical.parent() {
                if seen.insert(canonical.clone()) {
                    targets.push((canonical.clone(), root.to_owned()));
                }
            }
        } else if tx
            .send(ImportEvent::Error(i18n::fill(
                i18n::tr().err_unsupported_format,
                &[&canonical.display()],
            )))
            .is_err()
        {
            return;
        }
    }
    if !targets.is_empty() {
        let workers = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(2)
            .min(8)
            .min(targets.len())
            .max(1);
        let next = AtomicUsize::new(0);
        let stopped = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let targets = &targets;
                let next = &next;
                let stopped = &stopped;
                let tx = tx.clone();
                scope.spawn(move || loop {
                    if stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some((path, root)) = targets.get(index) else {
                        break;
                    };
                    let event = match guarded(|| load(path, root)) {
                        Ok(image) => ImportEvent::Image(image),
                        Err(err) => ImportEvent::Error(format!("{}: {err:#}", path.display())),
                    };
                    if tx.send(event).is_err() {
                        stopped.store(true, Ordering::Relaxed);
                        break;
                    }
                });
            }
        });
    }
    let _ = tx.send(ImportEvent::Finished);
}

pub fn reader(path: &Path) -> Result<ImageReader<std::io::BufReader<fs::File>>> {
    let mut reader = ImageReader::open(path)?.with_guessed_format()?;
    // Limita memoria decodificata e dimensioni per file danneggiati o ostili.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32_768);
    limits.max_image_height = Some(32_768);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader)
}

fn load(path: &Path, root: &Path) -> Result<ImportedImage> {
    let metadata = fs::metadata(path)?;
    // Non appiattire animazioni/multipagina silenziosamente in modalità sostituzione.
    // Il formato originale rimane visibile e la UI spiega la conversione del primo frame.
    let (image, format, _) =
        crate::metadata::decode_with_format(path, true).context(i18n::tr().err_decode)?;
    if image.width() == 0 || image.height() == 0 {
        bail!(i18n::tr().err_empty_image);
    }
    Ok(ImportedImage {
        source: Source {
            path: path.to_owned(),
            root: root.to_owned(),
            bytes: metadata.len(),
            modified: metadata.modified().ok(),
            format,
            dimensions: [image.width(), image.height()],
        },
        preview: image.thumbnail(480, 360).to_rgba8(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn collect(paths: Vec<PathBuf>, recursive: bool) -> Vec<ImportEvent> {
        let (tx, rx) = mpsc::sync_channel(8);
        let worker = std::thread::spawn(move || import(paths, recursive, HashSet::new(), tx));
        let events = rx.iter().collect();
        worker.join().unwrap();
        events
    }

    #[test]
    fn recursion_is_optional_and_preserves_root() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        fs::create_dir(&nested).unwrap();
        let image = image::RgbImage::new(10, 20);
        image.save(dir.path().join("a.png")).unwrap();
        image.save(nested.join("b.png")).unwrap();
        let root = dir.path().canonicalize().unwrap();
        let main_only = collect(vec![root.clone()], false);
        assert_eq!(
            main_only
                .iter()
                .filter(|event| matches!(event, ImportEvent::Image(_)))
                .count(),
            1
        );
        let recursive = collect(vec![root.clone()], true);
        let images: Vec<_> = recursive
            .iter()
            .filter_map(|event| match event {
                ImportEvent::Image(image) => Some(image),
                _ => None,
            })
            .collect();
        assert_eq!(images.len(), 2);
        assert!(images.iter().all(|image| image.source.root == root));
    }

    #[test]
    fn windows_paths_lose_the_verbatim_prefix() {
        for (path, expected) in [
            (r"\\?\C:\Foto\a.png", Some(r"C:\Foto\a.png")),
            (r"\\?\UNC\server\foto\a.png", Some(r"\\server\foto\a.png")),
            (r"\\?\Volume{1234}\a.png", None),
            (r"C:\a.png", None),
        ] {
            assert_eq!(plain_windows_path(path).as_deref(), expected);
        }
    }

    #[test]
    fn duplicate_paths_are_loaded_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        image::RgbImage::new(2, 2).save(&path).unwrap();
        let events = collect(vec![path.clone(), path], false);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ImportEvent::Image(_)))
                .count(),
            1
        );
    }

    #[test]
    fn corrupted_image_reports_error_and_completes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.png");
        fs::write(&path, b"not an image").unwrap();
        let events = collect(vec![path], false);
        assert!(events
            .iter()
            .any(|event| matches!(event, ImportEvent::Error(_))));
        assert!(matches!(events.last(), Some(ImportEvent::Finished)));
    }
}
