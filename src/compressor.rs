use crate::{
    i18n,
    metadata::{self, Metadata},
    model::{CompressionResult, Source},
    settings::{Destination, OutputFormat, ResizeEdge, Settings},
};
use anyhow::{anyhow, bail, Context, Result};
use image::{
    codecs::{
        avif::AvifEncoder,
        png::{CompressionType, FilterType, PngEncoder},
    },
    DynamicImage, ImageEncoder, ImageFormat,
};
use std::{
    borrow::Cow,
    collections::HashMap,
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::Sender,
        Arc,
    },
};

pub enum CompressionEvent {
    Started(usize),
    Completed(usize, std::result::Result<CompressionResult, String>),
    Finished { cancelled: bool },
}

#[cfg(test)]
pub fn run(
    sources: Vec<Source>,
    settings: Settings,
    tx: Sender<CompressionEvent>,
    cancel: Arc<AtomicBool>,
) {
    run_indexed(
        sources.into_iter().enumerate().collect(),
        settings,
        tx,
        cancel,
    );
}

pub fn run_indexed(
    jobs: Vec<(usize, Source)>,
    settings: Settings,
    tx: Sender<CompressionEvent>,
    cancel: Arc<AtomicBool>,
) {
    // Le cartelle di destinazione vanno decise tutte prima di scrivere il
    // primo file: dopo, la cartella esisterebbe e i file successivi salirebbero
    // di numero invece di condividere la stessa cartella.
    let folders = if settings.destination == Destination::SiblingFolder
        || (!settings.has_operation() && settings.download_dir.is_none())
    {
        let sources: Vec<&Source> = jobs.iter().map(|(_, source)| source).collect();
        plan_converted_folders(&sources)
    } else {
        HashMap::new()
    };
    if !jobs.is_empty() {
        let workers = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(2)
            .min(jobs.len())
            .max(1);
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let jobs = &jobs;
                let settings = &settings;
                let folders = &folders;
                let cancel = &cancel;
                let next = &next;
                let tx = tx.clone();
                scope.spawn(move || loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let slot = next.fetch_add(1, Ordering::Relaxed);
                    let Some((index, source)) = jobs.get(slot) else {
                        break;
                    };
                    let _ = tx.send(CompressionEvent::Started(*index));
                    let result = guarded(|| compress_in(source, settings, folders))
                        .map_err(|err| format!("{err:#}"));
                    let _ = tx.send(CompressionEvent::Completed(*index, result));
                });
            }
        });
    }
    let _ = tx.send(CompressionEvent::Finished {
        cancelled: cancel.load(Ordering::Relaxed),
    });
}

/// Isola un file dagli altri: un panic dentro un codec diventa un errore di
/// quel file invece di fermare l'intera elaborazione.
pub fn guarded<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(anyhow!(i18n::tr().err_codec_crash)))
}

/// File temporaneo di output. `tempfile` crea file leggibili solo dal
/// proprietario: qui valgono i permessi normali, ridotti dalla umask.
pub fn output_temp(folder: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(folder)
}

fn check_source(source: &Source) -> Result<()> {
    let metadata = fs::symlink_metadata(&source.path)?;
    if !metadata.is_file()
        || metadata.len() != source.bytes
        || metadata.modified().ok() != source.modified
    {
        bail!(i18n::tr().err_source_changed);
    }
    Ok(())
}

/// Suffisso della sottocartella creata nella modalità «cartella separata».
const CONVERTED_FOLDER_SUFFIX: &str = "_converted";

/// La cartella «<nome>_converted» dentro la radice delle immagini: se esiste
/// già, la prima libera viene numerata («_converted_1», «_converted_2»…).
fn converted_folder(root: &Path) -> Result<PathBuf> {
    // La radice di un volume (D:\ su Windows) non ha nome: resta il suffisso.
    let mut name = root.file_name().unwrap_or_default().to_os_string();
    name.push(CONVERTED_FOLDER_SUFFIX);
    for index in 0..10_000 {
        let candidate = if index == 0 {
            root.join(&name)
        } else {
            let mut numbered = name.clone();
            numbered.push(format!("_{index}"));
            root.join(numbered)
        };
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    bail!(i18n::tr().err_name_collisions);
}

/// Decide in anticipo la cartella di destinazione di ogni radice di
/// importazione, così tutti i file dello stesso run condividono lo stesso numero.
fn plan_converted_folders(sources: &[&Source]) -> HashMap<PathBuf, PathBuf> {
    let mut folders = HashMap::new();
    for source in sources {
        if !folders.contains_key(&source.root) {
            if let Ok(folder) = converted_folder(&source.root) {
                folders.insert(source.root.clone(), folder);
            }
        }
    }
    folders
}

pub fn output_path(
    source: &Source,
    settings: &Settings,
    folders: &HashMap<PathBuf, PathBuf>,
) -> Result<PathBuf> {
    let parent = source
        .path
        .parent()
        .context(i18n::tr().err_invalid_destination)?;
    if !settings.has_operation() {
        let file_name = source
            .path
            .file_name()
            .context(i18n::tr().err_invalid_destination)?;
        if let Some(dir) = &settings.download_dir {
            let relative = parent.strip_prefix(&source.root).unwrap_or(Path::new(""));
            return Ok(dir.join(relative).join(file_name));
        }
        let folder = folders
            .get(&source.root)
            .cloned()
            .map_or_else(|| converted_folder(&source.root), Ok)?;
        let relative = parent
            .strip_prefix(&source.root)
            .context(i18n::tr().err_invalid_destination)?;
        return Ok(folder.join(relative).join(file_name));
    }
    let format = settings.output_format(&source.format)?;
    let stem = source
        .path
        .file_stem()
        .context(i18n::tr().err_invalid_destination)?;
    let mut name = stem.to_os_string();
    // Nella cartella separata i file conservano il nome originale. Accanto
    // agli originali, il suffisso (con «_» automatico) distingue le copie.
    if settings.destination == Destination::SameFolder {
        name.push(settings.file_suffix());
    }
    name.push(format!(".{}", format.extension()));
    match settings.destination {
        Destination::SameFolder => Ok(parent.join(name)),
        Destination::Replace => {
            // Mantiene l'estensione originale, anche .jpeg/.JPG, se il codec non cambia.
            let same_codec =
                image::ImageFormat::from_path(&source.path).ok() == Some(image_format(format));
            Ok(if same_codec {
                source.path.clone()
            } else {
                parent.join(name)
            })
        }
        Destination::SiblingFolder => {
            let folder = folders
                .get(&source.root)
                .cloned()
                .map_or_else(|| converted_folder(&source.root), Ok)?;
            let relative = parent
                .strip_prefix(&source.root)
                .context(i18n::tr().err_invalid_destination)?;
            Ok(folder.join(relative).join(name))
        }
    }
}

fn image_format(format: OutputFormat) -> ImageFormat {
    match format {
        OutputFormat::Jpeg => ImageFormat::Jpeg,
        OutputFormat::Png => ImageFormat::Png,
        OutputFormat::WebP => ImageFormat::WebP,
        OutputFormat::Avif => ImageFormat::Avif,
        OutputFormat::Bmp => ImageFormat::Bmp,
        OutputFormat::Tiff => ImageFormat::Tiff,
        OutputFormat::Gif => ImageFormat::Gif,
    }
}

/// Versione per uso diretto nei test: la cartella «_converted»
/// viene decisa al momento, file per file.
#[cfg(test)]
pub fn compress(source: &Source, settings: &Settings) -> Result<CompressionResult> {
    compress_in(source, settings, &HashMap::new())
}

fn compress_in(
    source: &Source,
    settings: &Settings,
    folders: &HashMap<PathBuf, PathBuf>,
) -> Result<CompressionResult> {
    let t = i18n::tr();
    settings.validate()?;
    check_source(source)?;
    if !settings.has_operation() {
        let target = output_path(source, settings, folders)?;
        let original = fs::read(&source.path)?;
        let (bytes, warnings) = match settings
            .strip_metadata
            .then(|| crate::strip::strip(&original))
        {
            Some(None) => (original, vec![t.warn_metadata_kept.to_owned()]),
            Some(Some(clean)) => (clean, Vec::new()),
            None => (original, Vec::new()),
        };
        return save_bytes(&bytes, source, settings, &target, warnings);
    }
    let replace = settings.destination == Destination::Replace;
    if replace && matches!(source.format.as_str(), "Gif" | "Tiff") {
        bail!(t.err_replace_multiframe);
    }
    let heic = source.format == crate::heic::FORMAT;
    if replace && heic && !settings.convert_format {
        bail!(t.err_replace_heic);
    }
    let (image, mut metadata) = metadata::decode(&source.path, settings.strip_metadata)?;
    let format = settings.output_format(&source.format)?;
    // JPEG e TIFF salvano il grigio con trasparenza come RGB: il profilo per
    // la scala di grigi non descriverebbe più i pixel.
    let gray_alpha = image.color().has_alpha() && !image.color().has_color();
    let keep_icc = !settings.strip_metadata
        && match format {
            OutputFormat::Png => true,
            OutputFormat::Jpeg | OutputFormat::Tiff => !gray_alpha,
            _ => false,
        };
    let image = metadata::settle_color(image, &mut metadata, keep_icc);
    let image = resize(image, settings);
    let target = output_path(source, settings, folders)?;
    let parent = target.parent().context(t.err_invalid_destination)?;
    fs::create_dir_all(parent)?;
    // Scrive prima su un file temporaneo nello stesso filesystem. L'originale
    // non viene toccato finché codifica, flush e sync non sono terminati.
    let mut temp = output_temp(parent)?;
    encode(&image, format, settings, temp.as_file_mut(), &mut metadata)?;
    temp.as_file().sync_all()?;
    let output_bytes = temp.as_file().metadata()?.len();
    if output_bytes >= source.bytes {
        if settings.skip_if_larger {
            drop(temp);
            return keep_original(source, settings, folders);
        }
        // Solo compressione, nessuna modifica richiesta all'immagine: un file
        // più pesante non serve a nessuno, meglio l'originale. Se però i
        // metadati non si possono togliere, la privacy ha la precedenza.
        let only_compress = !settings.convert_format && !settings.resize && !heic;
        if only_compress {
            let original = fs::read(&source.path)?;
            let bytes = if settings.strip_metadata {
                crate::strip::strip(&original)
            } else {
                Some(original)
            };
            if let Some(bytes) = bytes {
                drop(temp);
                return save_bytes(&bytes, source, settings, &target, Vec::new());
            }
        }
    }
    let (path, warning) = save(temp, &target, source, settings)?;
    let original_retained = warning.is_some();
    metadata.warnings.extend(warning);
    Ok(CompressionResult {
        path,
        input_bytes: source.bytes,
        output_bytes,
        warning: join_warnings(metadata.warnings),
        original_retained,
    })
}

fn join_warnings(warnings: Vec<String>) -> Option<String> {
    (!warnings.is_empty()).then(|| warnings.join("\n"))
}

/// Sposta il file temporaneo a destinazione. L'eventuale avviso segnala che
/// l'originale da sostituire è rimasto al suo posto.
fn save(
    temp: tempfile::NamedTempFile,
    target: &Path,
    source: &Source,
    settings: &Settings,
) -> Result<(PathBuf, Option<String>)> {
    let t = i18n::tr();
    check_source(source)?;
    let replace = settings.has_operation() && settings.destination == Destination::Replace;
    if !replace {
        return Ok((persist_unique(temp, target)?, None));
    }
    fs::set_permissions(temp.path(), fs::metadata(&source.path)?.permissions())?;
    if target == source.path {
        temp.persist(target)
            .map_err(|err| err.error)
            .context(t.err_replace_failed)?;
        return Ok((target.to_owned(), None));
    }
    let path = persist_unique(temp, target)?;
    // Solo il file sorgente selezionato viene eliminato, mai un file di
    // destinazione preesistente.
    let warning = check_source(source)
        .and_then(|()| fs::remove_file(&source.path).map_err(Into::into))
        .err()
        .map(|err| i18n::fill(t.warn_original_kept, &[&err]));
    Ok((path, warning))
}

/// Salva una copia dell'originale, eventualmente ripulita, senza ricodificarla.
fn save_bytes(
    bytes: &[u8],
    source: &Source,
    settings: &Settings,
    target: &Path,
    mut warnings: Vec<String>,
) -> Result<CompressionResult> {
    let t = i18n::tr();
    // Da sostituire con sé stesso: riscriverlo cambierebbe solo data e
    // attributi del file.
    if settings.has_operation()
        && settings.destination == Destination::Replace
        && target == source.path
        && fs::read(&source.path)? == bytes
    {
        return Ok(CompressionResult {
            path: source.path.clone(),
            input_bytes: source.bytes,
            output_bytes: source.bytes,
            warning: join_warnings(warnings),
            original_retained: false,
        });
    }
    let parent = target.parent().context(t.err_invalid_destination)?;
    fs::create_dir_all(parent)?;
    let mut temp = output_temp(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    let (path, warning) = save(temp, target, source, settings)?;
    let original_retained = warning.is_some();
    warnings.extend(warning);
    Ok(CompressionResult {
        path,
        input_bytes: source.bytes,
        output_bytes: bytes.len() as u64,
        warning: join_warnings(warnings),
        original_retained,
    })
}

/// «Mantieni l'originale se più grande»: di norma non salva nulla. Se però
/// l'originale contiene metadati da rimuovere, ne salva una versione ripulita
/// (stessi pixel), altrimenti posizione e dati della fotocamera resterebbero.
fn keep_original(
    source: &Source,
    settings: &Settings,
    folders: &HashMap<PathBuf, PathBuf>,
) -> Result<CompressionResult> {
    let t = i18n::tr();
    let mut warnings = vec![t.warn_larger_kept.to_owned()];
    if settings.strip_metadata {
        let original = fs::read(&source.path)?;
        match crate::strip::strip(&original) {
            Some(clean) if clean != original => {
                let same_format = Settings {
                    convert_format: false,
                    // Mantiene `has_operation` anche se era attiva solo la conversione.
                    compression: true,
                    ..settings.clone()
                };
                let target = output_path(source, &same_format, folders)?;
                let warnings = vec![t.warn_larger_cleaned.to_owned()];
                return save_bytes(&clean, source, &same_format, &target, warnings);
            }
            Some(_) => {}
            None => warnings.push(t.warn_metadata_kept.into()),
        }
    }
    Ok(CompressionResult {
        path: source.path.clone(),
        input_bytes: source.bytes,
        output_bytes: source.bytes,
        warning: join_warnings(warnings),
        original_retained: true,
    })
}

/// Controlla anche alpha a 16 bit senza allocare una seconda immagine.
fn has_transparency(image: &DynamicImage) -> bool {
    macro_rules! check {
        ($buffer:expr, $alpha:expr, $max:expr) => {
            $buffer.pixels().any(|p| p[$alpha] < $max)
        };
    }
    match image {
        DynamicImage::ImageLumaA8(buffer) => check!(buffer, 1, u8::MAX),
        DynamicImage::ImageRgba8(buffer) => check!(buffer, 3, u8::MAX),
        DynamicImage::ImageLumaA16(buffer) => check!(buffer, 1, u16::MAX),
        DynamicImage::ImageRgba16(buffer) => check!(buffer, 3, u16::MAX),
        DynamicImage::ImageRgba32F(buffer) => check!(buffer, 3, 1.0),
        _ => false,
    }
}

fn composite_on_white(pixel: image::Rgba<u8>) -> image::Rgb<u8> {
    let alpha = pixel[3] as u32;
    image::Rgb(std::array::from_fn(|i| {
        ((pixel[i] as u32 * alpha + 255 * (255 - alpha) + 127) / 255) as u8
    }))
}

fn resize(image: DynamicImage, settings: &Settings) -> DynamicImage {
    let (width, height) = (image.width(), image.height());
    let edge = match settings.resize_edge {
        ResizeEdge::Long => width.max(height),
        ResizeEdge::Short => width.min(height),
    };
    if !settings.resize || edge <= settings.long_edge || edge == 0 {
        return image;
    }
    // Calcolo intero arrotondato: il lato scelto è esatto e l'altro mantiene
    // le proporzioni al pixel più vicino. Non aumenta mai le dimensioni.
    let scale = |value: u32| {
        ((value as u64 * settings.long_edge as u64 + edge as u64 / 2) / edge as u64).max(1) as u32
    };
    let (width, height) = (scale(width), scale(height));
    if !has_transparency(&image) {
        return image.resize_exact(width, height, RESIZE_FILTER);
    }
    use DynamicImage as D;
    match image.color() {
        image::ColorType::La8 => {
            D::ImageLumaA16(resize_alpha(image.to_luma_alpha16(), width, height))
                .to_luma_alpha8()
                .into()
        }
        image::ColorType::La16 => resize_alpha(image.to_luma_alpha16(), width, height).into(),
        image::ColorType::Rgba8 => D::ImageRgba16(resize_alpha(image.to_rgba16(), width, height))
            .to_rgba8()
            .into(),
        _ => resize_alpha(image.to_rgba16(), width, height).into(),
    }
}

const RESIZE_FILTER: image::imageops::FilterType = image::imageops::FilterType::Lanczos3;

/// Ridimensiona pesando ogni colore per la sua opacità: altrimenti il colore
/// nascosto dei pixel trasparenti sporcherebbe i bordi con un alone.
fn resize_alpha<P>(
    mut image: image::ImageBuffer<P, Vec<u16>>,
    width: u32,
    height: u32,
) -> image::ImageBuffer<P, Vec<u16>>
where
    P: image::Pixel<Subpixel = u16> + 'static,
{
    const MAX: u64 = u16::MAX as u64;
    // L'alpha è sempre l'ultimo canale.
    fn each<P: image::Pixel<Subpixel = u16>>(
        image: &mut image::ImageBuffer<P, Vec<u16>>,
        change: impl Fn(u64, u64) -> u64,
    ) {
        for pixel in image.pixels_mut() {
            if let Some((alpha, colors)) = pixel.channels_mut().split_last_mut() {
                for color in colors {
                    *color = change(u64::from(*color), u64::from(*alpha)) as u16;
                }
            }
        }
    }
    each(&mut image, |color, alpha| (color * alpha + MAX / 2) / MAX);
    let mut output = image::imageops::resize(&image, width, height, RESIZE_FILTER);
    each(&mut output, |color, alpha| {
        (color * MAX + alpha / 2)
            .checked_div(alpha)
            .map_or(0, |color| color.min(MAX))
    });
    output
}

/// Persistenza senza sovrascrittura, con retry anche in caso di collisioni concorrenti.
fn persist_unique(mut temp: tempfile::NamedTempFile, target: &Path) -> Result<PathBuf> {
    for index in 0..10_000 {
        let candidate = if index == 0 {
            target.to_owned()
        } else {
            let mut name = target
                .file_stem()
                .context(i18n::tr().err_invalid_destination)?
                .to_os_string();
            name.push(format!("_{index}"));
            if let Some(ext) = target.extension() {
                name.push(".");
                name.push(ext);
            }
            target.with_file_name(name)
        };
        match temp.persist_noclobber(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
                temp = err.file;
            }
            Err(err) => return Err(err.error.into()),
        }
    }
    bail!(i18n::tr().err_name_collisions)
}

/// Toglie il canale alpha quando ogni pixel è opaco: nei formati senza perdita
/// un quarto canale inutile può rendere il file più grande dell'originale.
fn drop_opaque_alpha(image: &DynamicImage) -> Cow<'_, DynamicImage> {
    if !image.color().has_alpha() || has_transparency(image) {
        return Cow::Borrowed(image);
    }
    Cow::Owned(match image.color() {
        image::ColorType::La8 => DynamicImage::ImageLuma8(image.to_luma8()),
        image::ColorType::La16 => DynamicImage::ImageLuma16(image.to_luma16()),
        image::ColorType::Rgba16 => DynamicImage::ImageRgb16(image.to_rgb16()),
        _ => DynamicImage::ImageRgb8(image.to_rgb8()),
    })
}

/// Riporta i pixel in virgola mobile a un tipo intero scrivibile ovunque.
fn integer_samples(image: &DynamicImage) -> Cow<'_, DynamicImage> {
    match image {
        DynamicImage::ImageRgb32F(_) => Cow::Owned(DynamicImage::ImageRgb16(image.to_rgb16())),
        DynamicImage::ImageRgba32F(_) => Cow::Owned(DynamicImage::ImageRgba16(image.to_rgba16())),
        _ => Cow::Borrowed(image),
    }
}

fn encode(
    image: &DynamicImage,
    format: OutputFormat,
    settings: &Settings,
    file: &mut fs::File,
    metadata: &mut Metadata,
) -> Result<()> {
    let image = integer_samples(image);
    let image = drop_opaque_alpha(&image);
    let image = image.as_ref();
    let mut writer = BufWriter::new(file);
    match format {
        OutputFormat::Jpeg => encode_jpeg(image, settings, &mut writer, metadata)?,
        OutputFormat::Png => encode_png(image, settings, &mut writer, metadata)?,
        OutputFormat::Tiff => encode_tiff(image, settings, &mut writer, metadata)?,
        OutputFormat::WebP => {
            metadata::unsupported_exif(metadata);
            // Limite del formato: 14 bit per lato.
            const MAX_SIDE: u32 = 16_383;
            if image.width().max(image.height()) > MAX_SIDE {
                bail!(i18n::fill(i18n::tr().err_webp_size, &[&MAX_SIDE]));
            }
            let (rgb, rgba);
            let encoder = if image.color().has_alpha() {
                rgba = image.to_rgba8();
                webp::Encoder::from_rgba(rgba.as_raw(), rgba.width(), rgba.height())
            } else {
                rgb = image.to_rgb8();
                webp::Encoder::from_rgb(rgb.as_raw(), rgb.width(), rgb.height())
            };
            let quality = if settings.compression {
                f32::from(settings.quality)
            } else {
                75.0
            };
            let encoded = encoder
                .encode_simple(!settings.compression, quality)
                .map_err(|err| anyhow!("WebP: {err:?}"))?;
            writer.write_all(&encoded)?;
        }
        OutputFormat::Avif => {
            // Questo encoder lega qualità colore e alpha: usa il massimo per
            // non degradare la trasparenza, senza richiedere scelte all'utente.
            let alpha = image.color().has_alpha();
            let quality = if alpha {
                100
            } else {
                settings.encoding_quality().max(1)
            };
            let mut encoder = AvifEncoder::new_with_speed_quality(&mut writer, 6, quality);
            metadata::apply_exif(&mut encoder, metadata);
            let (width, height) = (image.width(), image.height());
            if alpha {
                let pixels = image.to_rgba8();
                encoder.write_image(&pixels, width, height, image::ExtendedColorType::Rgba8)?;
            } else {
                let pixels = image.to_rgb8();
                encoder.write_image(&pixels, width, height, image::ExtendedColorType::Rgb8)?;
            }
        }
        OutputFormat::Bmp => {
            metadata::unsupported_exif(metadata);
            // RGBA forza il contenitore BMP con canale alpha anche per input
            // in scala di grigi con trasparenza.
            let pixels = if image.color().has_alpha() {
                DynamicImage::ImageRgba8(image.to_rgba8())
            } else if image.color().has_color() {
                DynamicImage::ImageRgb8(image.to_rgb8())
            } else {
                DynamicImage::ImageLuma8(image.to_luma8())
            };
            pixels.write_to(&mut writer, image_format(format))?;
        }
        OutputFormat::Gif => {
            metadata::unsupported_exif(metadata);
            let mut rgba = image.to_rgba8();
            // GIF conserva la trasparenza totale. I livelli parziali non
            // supportati vengono composti su bianco, anche dopo il resize.
            for pixel in rgba.pixels_mut() {
                if pixel[3] > 0 && pixel[3] < 255 {
                    let rgb = composite_on_white(*pixel);
                    *pixel = image::Rgba([rgb[0], rgb[1], rgb[2], 255]);
                }
            }
            image::codecs::gif::GifEncoder::new(&mut writer).encode(
                rgba.as_raw(),
                rgba.width(),
                rgba.height(),
                image::ExtendedColorType::Rgba8,
            )?;
        }
    }
    writer.flush()?;
    Ok(())
}

/// JPEG progressivo con mozjpeg: a parità di qualità produce file più piccoli
/// dell'encoder di base.
fn encode_jpeg(
    image: &DynamicImage,
    settings: &Settings,
    writer: &mut impl Write,
    metadata: &mut Metadata,
) -> Result<()> {
    const EXIF: &[u8] = b"Exif\0\0";
    /// Un segmento JPEG contiene al massimo 65533 byte utili.
    const MAX_SEGMENT: usize = 65_533;
    let quality = settings.encoding_quality().max(1);
    let (width, height) = (image.width() as usize, image.height() as usize);
    let (space, pixels) = if image.color().has_alpha() {
        // JPEG non supporta alpha: composizione su bianco, non su nero.
        let rgba = image.to_rgba8();
        let pixels = rgba
            .pixels()
            .flat_map(|&pixel| composite_on_white(pixel).0)
            .collect();
        (mozjpeg::ColorSpace::JCS_RGB, pixels)
    } else if image.color().has_color() {
        (
            mozjpeg::ColorSpace::JCS_RGB,
            Cow::Owned(image.to_rgb8().into_raw()),
        )
    } else {
        (
            mozjpeg::ColorSpace::JCS_GRAYSCALE,
            Cow::Owned(image.to_luma8().into_raw()),
        )
    };
    let mut markers = Vec::new();
    if let Some(exif) = &metadata.exif {
        if exif.len() + EXIF.len() <= MAX_SEGMENT {
            markers.push((1, [EXIF, exif].concat()));
        } else {
            metadata::unsupported_exif(metadata);
        }
    }
    if let Some(icc) = &metadata.icc {
        // Non `write_icc_profile`: numera i blocchi da 0, mentre lo standard
        // parte da 1 e gli altri programmi scarterebbero il profilo.
        const HEADER: &[u8] = b"ICC_PROFILE\0";
        let chunks = icc.chunks(MAX_SEGMENT - HEADER.len() - 2);
        if let Ok(total) = u8::try_from(chunks.len()) {
            for (number, chunk) in (1..=total).zip(chunks) {
                markers.push((2, [HEADER, &[number, total], chunk].concat()));
            }
        }
    }
    let compress = |trellis: bool| -> Result<Vec<u8>> {
        let mut encoder = mozjpeg::Compress::new(space);
        if !trellis {
            encoder.set_fastest_defaults();
            encoder.set_progressive_mode();
            encoder.set_optimize_coding(true);
        }
        encoder.set_size(width, height);
        encoder.set_quality(f32::from(quality));
        if space == mozjpeg::ColorSpace::JCS_RGB {
            // Colore a metà risoluzione, tranne alle qualità alte.
            let sampling = if quality >= 90 { (1, 1) } else { (2, 2) };
            encoder.set_chroma_sampling_pixel_sizes(sampling, sampling);
        }
        let mut started = encoder.start_compress(Vec::new())?;
        for (app, data) in &markers {
            started.write_marker(mozjpeg::Marker::APP(*app), data);
        }
        started.write_scanlines(&pixels)?;
        Ok(started.finish()?)
    };
    let mut output = compress(true)?;
    // La quantizzazione «trellis» dimezza il peso delle foto, ma cancella i
    // dettagli finissimi (retini, scansioni in bianco e nero). Se una zona si
    // allontana molto dall'originale si prova la codifica normale, tenendola
    // solo quando è davvero molto più fedele.
    const SUSPICIOUS: f32 = 8.0;
    let error = worst_tile_error(&pixels, width, &output);
    if error > SUSPICIOUS {
        let plain = compress(false)?;
        if worst_tile_error(&pixels, width, &plain) < error / 2.0 {
            output = plain;
        }
    }
    writer.write_all(&output)?;
    Ok(())
}

/// Differenza media per campione nel riquadro 64×64 riuscito peggio.
fn worst_tile_error(pixels: &[u8], width: usize, jpeg: &[u8]) -> f32 {
    const TILE: usize = 64;
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(jpeg), ImageFormat::Jpeg);
    // Sono dati appena prodotti da noi: nessun limite di dimensione.
    reader.no_limits();
    let Ok(decoded) = reader.decode() else {
        return 0.0;
    };
    let row = width * usize::from(decoded.color().channel_count());
    let decoded = decoded.as_bytes();
    if decoded.len() != pixels.len() || row == 0 {
        return 0.0;
    }
    let tile = TILE * (row / width);
    let mut worst = 0.0f32;
    for (original, saved) in pixels.chunks(row * TILE).zip(decoded.chunks(row * TILE)) {
        let mut totals = vec![(0u32, 0u32); row.div_ceil(tile)];
        for (original, saved) in original.chunks(row).zip(saved.chunks(row)) {
            for ((sum, count), (a, b)) in totals
                .iter_mut()
                .zip(original.chunks(tile).zip(saved.chunks(tile)))
            {
                *sum += a
                    .iter()
                    .zip(b)
                    .map(|(a, b)| u32::from(a.abs_diff(*b)))
                    .sum::<u32>();
                *count += a.len() as u32;
            }
        }
        for (sum, count) in totals {
            worst = worst.max(sum as f32 / count as f32);
        }
    }
    worst
}

fn encode_png(
    image: &DynamicImage,
    settings: &Settings,
    writer: &mut impl Write,
    metadata: &mut Metadata,
) -> Result<()> {
    if !settings.compression {
        let mut encoder = PngEncoder::new_with_quality(
            writer,
            CompressionType::Uncompressed,
            FilterType::NoFilter,
        );
        metadata::apply_exif(&mut encoder, metadata);
        if let Some(icc) = &metadata.icc {
            encoder.set_icc_profile(icc.clone())?;
        }
        encoder.write_image(
            image.as_bytes(),
            image.width(),
            image.height(),
            image.color().into(),
        )?;
        return Ok(());
    }
    let optimize = |(color, depth, pixels)| -> Result<Vec<u8>> {
        let mut raw = oxipng::RawImage::new(image.width(), image.height(), color, depth, pixels)?;
        if let Some(icc) = &metadata.icc {
            raw.add_icc_profile(icc);
        }
        if let Some(exif) = &metadata.exif {
            raw.add_png_chunk(*b"eXIf", exif.clone());
        }
        Ok(raw.create_optimized_png(&oxipng::Options::from_preset(2))?)
    };
    let mut output = optimize(png_pixels(image))?;
    if let Some(indexed) = png_palette(image, settings.quality) {
        // Su sfumature regolari il dithering pesa più dei pixel originali.
        let indexed = optimize(indexed)?;
        if indexed.len() < output.len() {
            output = indexed;
        }
    }
    writer.write_all(&output)?;
    Ok(())
}

type PngPixels = (oxipng::ColorType, oxipng::BitDepth, Vec<u8>);

/// Pixel originali nel formato di oxipng.
fn png_pixels(image: &DynamicImage) -> PngPixels {
    use oxipng::{BitDepth, ColorType};
    let color = match (image.color().has_color(), image.color().has_alpha()) {
        (true, true) => ColorType::RGBA,
        (true, false) => ColorType::RGB {
            transparent_color: None,
        },
        (false, true) => ColorType::GrayscaleAlpha,
        (false, false) => ColorType::Grayscale {
            transparent_shade: None,
        },
    };
    let sixteen_bit = |samples: &[u16]| samples.iter().flat_map(|s| s.to_be_bytes()).collect();
    let wide = match image {
        DynamicImage::ImageLuma16(buffer) => Some(sixteen_bit(buffer)),
        DynamicImage::ImageLumaA16(buffer) => Some(sixteen_bit(buffer)),
        DynamicImage::ImageRgb16(buffer) => Some(sixteen_bit(buffer)),
        DynamicImage::ImageRgba16(buffer) => Some(sixteen_bit(buffer)),
        _ => None,
    };
    match wide {
        Some(pixels) => (color, BitDepth::Sixteen, pixels),
        None => (color, BitDepth::Eight, image.as_bytes().to_vec()),
    }
}

/// Versione a tavolozza, se la qualità richiesta la consente. Le immagini a
/// 16 bit restano sempre senza perdita e il grigio opaco ha già al massimo
/// 256 livelli.
fn png_palette(image: &DynamicImage, quality: u8) -> Option<PngPixels> {
    let color = image.color();
    let channels = u16::from(color.channel_count());
    if quality >= 100 || channels == 1 || color.bits_per_pixel() / channels != 8 {
        return None;
    }
    let rgba = image.to_rgba8();
    // Fino a 256 colori oxipng crea la tavolozza da solo, senza perdita.
    if !more_than_256_colors(&rgba) {
        return None;
    }
    let indexed = crate::quantize::quantize(&rgba, quality)?;
    let palette = indexed
        .palette
        .iter()
        .map(|&[r, g, b, a]| oxipng::RGBA8::new(r, g, b, a))
        .collect();
    Some((
        oxipng::ColorType::Indexed { palette },
        oxipng::BitDepth::Eight,
        indexed.indices,
    ))
}

fn more_than_256_colors(image: &image::RgbaImage) -> bool {
    let mut colors = std::collections::HashSet::new();
    image
        .pixels()
        .any(|pixel| colors.insert(pixel.0) && colors.len() > 256)
}

fn encode_tiff(
    image: &DynamicImage,
    settings: &Settings,
    writer: &mut (impl Write + std::io::Seek),
    metadata: &mut Metadata,
) -> Result<()> {
    use tiff::{
        encoder::{colortype, Compression, DeflateLevel, TiffEncoder},
        tags::{ExtraSamples, Predictor, Tag},
    };
    metadata::unsupported_exif(metadata);
    let mut encoder = TiffEncoder::new(writer)?;
    if settings.compression {
        encoder = encoder
            .with_compression(Compression::Deflate(DeflateLevel::Balanced))
            .with_predictor(Predictor::Horizontal);
    }
    macro_rules! write {
        ($kind:ty, $buffer:expr, $alpha:expr) => {{
            let mut page = encoder.new_image::<$kind>(image.width(), image.height())?;
            if $alpha {
                // RGBA conta già quattro canali: qui si dichiara solo che cos'è
                // il quarto, senza aggiungerne un quinto.
                let kind = [ExtraSamples::UnassociatedAlpha.to_u16()];
                page.encoder().write_tag(Tag::ExtraSamples, &kind[..])?;
            }
            if let Some(icc) = &metadata.icc {
                page.encoder().write_tag(Tag::IccProfile, icc.as_slice())?;
            }
            page.write_data($buffer.as_raw())?;
        }};
    }
    match image {
        DynamicImage::ImageLuma8(b) => write!(colortype::Gray8, b, false),
        DynamicImage::ImageLuma16(b) => write!(colortype::Gray16, b, false),
        DynamicImage::ImageRgb8(b) => write!(colortype::RGB8, b, false),
        DynamicImage::ImageRgb16(b) => write!(colortype::RGB16, b, false),
        DynamicImage::ImageLumaA16(_) | DynamicImage::ImageRgba16(_) => {
            write!(colortype::RGBA16, image.to_rgba16(), true)
        }
        _ => write!(colortype::RGBA8, image.to_rgba8(), true),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_edge_resize_handles_landscape_portrait_and_rounding() {
        let settings = Settings {
            resize: true,
            resize_edge: ResizeEdge::Short,
            long_edge: 100,
            ..Default::default()
        };
        for (width, height, expected) in [
            (600, 400, (150, 100)),
            (400, 600, (100, 150)),
            (601, 400, (150, 100)),
            (400, 400, (100, 100)),
        ] {
            let output = resize(DynamicImage::new_rgb8(width, height), &settings);
            assert_eq!((output.width(), output.height()), expected);
        }
    }

    #[test]
    fn selected_edge_never_upscales() {
        for edge in [ResizeEdge::Long, ResizeEdge::Short] {
            let settings = Settings {
                resize: true,
                resize_edge: edge,
                long_edge: 200,
                ..Default::default()
            };
            let output = resize(DynamicImage::new_rgb8(100, 50), &settings);
            assert_eq!((output.width(), output.height()), (100, 50));
        }
        // Il lato lungo può essere > target: in modalità lato corto non
        // ridimensioniamo se il lato corto è già al di sotto del limite.
        let settings = Settings {
            resize: true,
            resize_edge: ResizeEdge::Short,
            long_edge: 100,
            ..Default::default()
        };
        let output = resize(DynamicImage::new_rgb8(1000, 50), &settings);
        assert_eq!((output.width(), output.height()), (1000, 50));
    }

    fn fixture(dir: &Path) -> Source {
        let path = dir.join("test.png");
        image::RgbaImage::from_pixel(32, 16, image::Rgba([255, 0, 0, 128]))
            .save(&path)
            .unwrap();
        let meta = fs::metadata(&path).unwrap();
        Source {
            path,
            root: dir.to_owned(),
            bytes: meta.len(),
            modified: meta.modified().ok(),
            format: "Png".into(),
            dimensions: [32, 16],
        }
    }

    fn alpha_fixture(dir: &Path) -> Source {
        let mut source = fixture(dir);
        image::RgbaImage::from_fn(16, 16, |x, y| {
            image::Rgba([40, 120, 200, (x + y * 16) as u8])
        })
        .save(&source.path)
        .unwrap();
        let meta = fs::metadata(&source.path).unwrap();
        source.bytes = meta.len();
        source.modified = meta.modified().ok();
        source.dimensions = [16, 16];
        source
    }

    #[test]
    fn conversion_only_ignores_hidden_compression_quality_for_every_codec() {
        let dir = tempfile::tempdir().unwrap();
        let source = alpha_fixture(dir.path());
        for format in OutputFormat::ALL {
            let mut settings = Settings {
                compression: false,
                convert_format: true,
                quality: 1,
                destination: Destination::SameFolder,
                format,
                ..Default::default()
            };
            assert_eq!(
                settings.action_label(crate::settings::Language::It),
                "Converti immagini"
            );
            let low = compress(&source, &settings).unwrap();
            settings.quality = 100;
            let high = compress(&source, &settings).unwrap();
            assert_eq!(
                fs::read(low.path).unwrap(),
                fs::read(high.path).unwrap(),
                "Il cursore nascosto non deve influire sulla conversione {format:?}"
            );
        }
    }

    #[test]
    fn conversion_only_webp_is_lossless_and_preserves_alpha() {
        let dir = tempfile::tempdir().unwrap();
        let source = alpha_fixture(dir.path());
        let settings = Settings {
            compression: false,
            convert_format: true,
            format: OutputFormat::WebP,
            quality: 1,
            destination: Destination::SameFolder,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        let original = image::open(&source.path).unwrap().to_rgba8();
        let output = image::open(&result.path).unwrap().to_rgba8();
        for (input, output) in original.pixels().zip(output.pixels()) {
            assert_eq!(input[3], output[3]);
            if input[3] != 0 {
                assert_eq!(input, output);
            }
        }
    }

    #[test]
    fn conversion_only_png_disables_compression_without_changing_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        let mut settings = Settings {
            compression: false,
            convert_format: true,
            format: OutputFormat::Png,
            destination: Destination::SameFolder,
            ..Default::default()
        };
        let uncompressed = compress(&source, &settings).unwrap();
        settings.compression = true;
        let compressed = compress(&source, &settings).unwrap();
        assert!(uncompressed.output_bytes > compressed.output_bytes);
        assert_eq!(
            image::open(uncompressed.path).unwrap().to_rgba8(),
            image::open(compressed.path).unwrap().to_rgba8()
        );
    }

    #[test]
    fn disabled_operations_copy_originals_and_resize_only_still_works() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        let custom_dir = tempfile::tempdir().unwrap();
        let mut settings = Settings {
            compression: false,
            convert_format: false,
            resize: false,
            download_dir: Some(custom_dir.path().to_owned()),
            ..Default::default()
        };
        let copied = compress(&source, &settings).unwrap();
        assert_eq!(copied.path, custom_dir.path().join("test.png"));
        assert_eq!(
            fs::read(&copied.path).unwrap(),
            fs::read(&source.path).unwrap()
        );

        settings.download_dir = None;
        let sibling_copied = compress(&source, &settings).unwrap();
        assert!(sibling_copied.path.starts_with(dir.path()));
        assert_ne!(sibling_copied.path, source.path);
        assert_eq!(
            fs::read(&sibling_copied.path).unwrap(),
            fs::read(&source.path).unwrap()
        );

        settings.destination = Destination::SameFolder;
        settings.resize = true;
        settings.long_edge = 16;
        let output = compress(&source, &settings).unwrap();
        assert_eq!(image::image_dimensions(output.path).unwrap(), (16, 8));
        assert!(source.path.exists());
    }

    #[test]
    fn optional_conversion_preserves_each_original_format() {
        let dir = tempfile::tempdir().unwrap();
        for format in OutputFormat::ALL {
            // AVIF è solo in uscita.
            if format == OutputFormat::Avif {
                continue;
            }
            let path = dir.path().join(format!("input.{}", format.extension()));
            DynamicImage::new_rgb8(8, 4).save(&path).unwrap();
            let meta = fs::metadata(&path).unwrap();
            let source = Source {
                path,
                root: dir.path().to_owned(),
                bytes: meta.len(),
                modified: meta.modified().ok(),
                format: format!("{format:?}"),
                dimensions: [8, 4],
            };
            let settings = Settings {
                destination: Destination::SameFolder,
                // Ignorato se l'utente non sceglie di convertire.
                format: OutputFormat::WebP,
                ..Default::default()
            };
            let result = compress(&source, &settings).unwrap();
            assert_eq!(
                image::ImageReader::open(&result.path).unwrap().format(),
                Some(image_format(format))
            );
            assert!(source.path.exists());
        }
    }

    #[test]
    fn conversion_preserves_all_eight_bit_alpha_levels() {
        let dir = tempfile::tempdir().unwrap();
        let source = alpha_fixture(dir.path());
        let expected = image::open(&source.path).unwrap().to_rgba8();
        for format in [
            OutputFormat::Png,
            OutputFormat::WebP,
            OutputFormat::Bmp,
            OutputFormat::Tiff,
        ] {
            let settings = Settings {
                destination: Destination::SameFolder,
                convert_format: true,
                format,
                ..Default::default()
            };
            let result = compress(&source, &settings).unwrap();
            let output = image::open(&result.path).unwrap().to_rgba8();
            assert_eq!(output.dimensions(), expected.dimensions());
            for (input, output) in expected.pixels().zip(output.pixels()) {
                assert_eq!(input[3], output[3], "Alpha non conservato in {format:?}");
            }
            assert!(result.warning.is_none());
        }
    }

    #[test]
    fn png_and_tiff_keep_sixteen_bit_alpha() {
        let dir = tempfile::tempdir().unwrap();
        let mut source = fixture(dir.path());
        let original = image::ImageBuffer::from_fn(4, 1, |x, _| {
            image::Rgba([1000_u16, 2000, 3000, [0, 1, 32768, 65534][x as usize]])
        });
        DynamicImage::ImageRgba16(original.clone())
            .save(&source.path)
            .unwrap();
        let meta = fs::metadata(&source.path).unwrap();
        source.bytes = meta.len();
        source.modified = meta.modified().ok();
        for format in [OutputFormat::Png, OutputFormat::Tiff] {
            let settings = Settings {
                destination: Destination::SameFolder,
                convert_format: true,
                format,
                ..Default::default()
            };
            let result = compress(&source, &settings).unwrap();
            let output = image::open(result.path).unwrap();
            assert_eq!(output.color(), image::ColorType::Rgba16);
            assert_eq!(output.to_rgba16(), original);
        }
    }

    #[test]
    fn transparent_images_convert_immediately_to_jpeg_and_gif() {
        let dir = tempfile::tempdir().unwrap();
        let source = alpha_fixture(dir.path());
        let original = fs::read(&source.path).unwrap();
        for format in [OutputFormat::Jpeg, OutputFormat::Gif] {
            let settings = Settings {
                destination: Destination::SameFolder,
                convert_format: true,
                format,
                ..Default::default()
            };
            let result = compress(&source, &settings).unwrap();
            assert!(result.path.exists());
            assert!(result.warning.is_none());
            assert_eq!(fs::read(&source.path).unwrap(), original);
        }
    }

    #[test]
    fn transparency_detection_checks_actual_alpha_at_native_precision() {
        let barely_transparent = DynamicImage::ImageRgba16(image::ImageBuffer::from_pixel(
            1,
            1,
            image::Rgba([0, 0, 0, 65534]),
        ));
        assert!(has_transparency(&barely_transparent));
        let opaque = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([40, 120, 200, 255]),
        ));
        assert!(!has_transparency(&opaque));
        let grayscale = DynamicImage::ImageLumaA8(image::ImageBuffer::from_pixel(
            1,
            1,
            image::LumaA([100, 128]),
        ));
        assert!(has_transparency(&grayscale));
    }

    #[test]
    fn jpeg_automatically_composites_transparency_on_white() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        let settings = Settings {
            destination: Destination::SameFolder,
            convert_format: true,
            format: OutputFormat::Jpeg,
            quality: 100,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        assert!(result.warning.is_none());
        let output = image::open(result.path).unwrap().to_rgb8();
        let pixel = output.get_pixel(0, 0);
        assert!(pixel[0] >= 250);
        assert!((pixel[1] as i32 - 127).abs() <= 3);
        assert!((pixel[2] as i32 - 127).abs() <= 3);
        assert!(source.path.exists());
    }

    #[test]
    fn jpeg_fully_transparent_pixels_become_white() {
        let dir = tempfile::tempdir().unwrap();
        let mut source = fixture(dir.path());
        image::RgbaImage::from_pixel(8, 4, image::Rgba([0, 0, 0, 0]))
            .save(&source.path)
            .unwrap();
        let meta = fs::metadata(&source.path).unwrap();
        source.bytes = meta.len();
        source.modified = meta.modified().ok();
        let settings = Settings {
            destination: Destination::SameFolder,
            convert_format: true,
            format: OutputFormat::Jpeg,
            quality: 100,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        let output = image::open(result.path).unwrap().to_rgb8();
        assert!(output.pixels().all(|p| p.0.iter().all(|&c| c >= 254)));
        assert!(result.warning.is_none());
    }

    #[test]
    fn gif_automatically_composites_partial_alpha_on_white() {
        let dir = tempfile::tempdir().unwrap();
        let source = alpha_fixture(dir.path());
        let original = image::open(&source.path).unwrap().to_rgba8();
        let settings = Settings {
            destination: Destination::SameFolder,
            convert_format: true,
            format: OutputFormat::Gif,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        let output = image::open(result.path).unwrap().to_rgba8();
        for (input, output) in original.pixels().zip(output.pixels()) {
            if input[3] == 0 {
                assert_eq!(output[3], 0);
            } else {
                assert_eq!(output[3], 255);
                assert_eq!(output.0[..3], composite_on_white(*input).0);
            }
        }
        assert!(result.warning.is_none());
    }

    #[test]
    fn gif_preserves_binary_transparency() {
        let dir = tempfile::tempdir().unwrap();
        let mut source = fixture(dir.path());
        image::RgbaImage::from_fn(8, 4, |x, _| {
            image::Rgba([40, 120, 200, if x < 4 { 0 } else { 255 }])
        })
        .save(&source.path)
        .unwrap();
        let meta = fs::metadata(&source.path).unwrap();
        source.bytes = meta.len();
        source.modified = meta.modified().ok();
        let settings = Settings {
            destination: Destination::SameFolder,
            convert_format: true,
            format: OutputFormat::Gif,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        let output = image::open(result.path).unwrap().to_rgba8();
        for (x, _, pixel) in output.enumerate_pixels() {
            assert_eq!(pixel[3], if x < 4 { 0 } else { 255 });
        }
        assert!(result.warning.is_none());
    }

    #[test]
    fn transparent_avif_converts_automatically() {
        let dir = tempfile::tempdir().unwrap();
        let source = alpha_fixture(dir.path());
        let settings = Settings {
            destination: Destination::SameFolder,
            convert_format: true,
            format: OutputFormat::Avif,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        assert!(result.output_bytes > 0);
        assert!(result.warning.is_none());
    }

    #[test]
    fn preserves_relative_structure() {
        let dir = tempfile::tempdir().unwrap();
        let mut source = fixture(dir.path());
        source.root = PathBuf::from("/photos");
        source.path = PathBuf::from("/photos/holiday/a.png");
        let no_folders: HashMap<PathBuf, PathBuf> = HashMap::new();
        // Cartella separata: sottocartella «_converted» dentro la radice,
        // con i nomi dei file originali.
        assert_eq!(
            output_path(&source, &Settings::default(), &no_folders).unwrap(),
            PathBuf::from("/photos/photos_converted/holiday/a.png")
        );
        // Accanto agli originali: il suffisso con «_» automatico distingue le copie.
        let settings = Settings {
            destination: Destination::SameFolder,
            ..Default::default()
        };
        assert_eq!(
            output_path(&source, &settings, &no_folders).unwrap(),
            PathBuf::from("/photos/holiday/a_compressed.png")
        );
    }

    #[test]
    fn converted_folder_gets_numbered_when_it_already_exists() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("photos");
        fs::create_dir_all(root.join("photos_converted")).unwrap();
        // La numerazione segue la stessa convenzione dei file: _1, _2…
        assert_eq!(
            converted_folder(&root).unwrap(),
            root.join("photos_converted_1")
        );
        fs::create_dir_all(root.join("photos_converted_1")).unwrap();
        assert_eq!(
            converted_folder(&root).unwrap(),
            root.join("photos_converted_2")
        );
    }

    #[test]
    fn one_run_shares_a_single_numbered_converted_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("photos");
        fs::create_dir_all(&root).unwrap();
        // Una run precedente ha già prodotto «photos_converted».
        fs::create_dir_all(root.join("photos_converted")).unwrap();
        let mut first = fixture(dir.path());
        first.root = root.clone();
        let mut second = fixture(dir.path());
        second.root = root.clone();
        let folders = plan_converted_folders(&[&first, &second]);
        let folder = folders.get(&root).unwrap();
        assert_eq!(folder, &root.join("photos_converted_1"));
        // Anche dopo che il primo file ha creato la cartella, il secondo
        // deve finire nella stessa: il numero non avanza durante la run.
        fs::create_dir_all(folder).unwrap();
        assert_eq!(folders.get(&root).unwrap(), folder);
        assert_eq!(folders.len(), 1);
    }

    #[test]
    fn collision_does_not_overwrite_and_resize_keeps_ratio() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        let settings = Settings {
            destination: Destination::SameFolder,
            format: OutputFormat::Png,
            resize: true,
            long_edge: 16,
            ..Default::default()
        };
        let first = compress(&source, &settings).unwrap();
        let second = compress(&source, &settings).unwrap();
        assert_ne!(first.path, second.path);
        assert!(source.path.exists());
        assert_eq!(image::image_dimensions(second.path).unwrap(), (16, 8));
    }

    #[test]
    fn encodes_all_formats() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        for format in OutputFormat::ALL {
            let settings = Settings {
                destination: Destination::SameFolder,
                convert_format: true,
                format,
                ..Default::default()
            };
            let result = compress(&source, &settings).unwrap();
            assert!(result.output_bytes > 0);
            assert_eq!(
                image::ImageReader::open(result.path)
                    .unwrap()
                    .with_guessed_format()
                    .unwrap()
                    .format(),
                Some(image_format(format))
            );
        }
    }

    #[test]
    fn replacement_with_conversion_removes_only_original() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        let occupied = dir.path().join("test.jpg");
        fs::write(&occupied, b"keep me").unwrap();
        let settings = Settings {
            destination: Destination::Replace,
            convert_format: true,
            format: OutputFormat::Jpeg,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        assert!(!source.path.exists());
        assert!(result.path.exists());
        assert_eq!(fs::read(occupied).unwrap(), b"keep me");
    }

    #[test]
    fn changed_source_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        fs::write(&source.path, b"changed").unwrap();
        assert!(compress(&source, &Settings::default()).is_err());
        assert_eq!(fs::read(&source.path).unwrap(), b"changed");
    }

    #[test]
    fn same_format_replacement_is_decodable() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        let settings = Settings {
            destination: Destination::Replace,
            format: OutputFormat::Png,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        assert_eq!(result.path, source.path);
        assert!(image::open(result.path).is_ok());
    }

    #[test]
    fn parallel_run_processes_batch_and_shares_converted_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vacanze");
        fs::create_dir(&root).unwrap();
        let mut sources = Vec::new();
        for index in 0..12 {
            let path = root.join(format!("foto_{index}.png"));
            image::RgbImage::from_pixel(16, 12, image::Rgb([index as u8 * 20, 80, 140]))
                .save(&path)
                .unwrap();
            let meta = fs::metadata(&path).unwrap();
            sources.push(Source {
                path,
                root: root.clone(),
                bytes: meta.len(),
                modified: meta.modified().ok(),
                format: "Png".into(),
                dimensions: [16, 12],
            });
        }
        let settings = Settings {
            destination: Destination::SiblingFolder,
            convert_format: true,
            format: OutputFormat::Jpeg,
            ..Default::default()
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        run(sources, settings, tx, cancel);
        let events: Vec<_> = rx.iter().collect();
        let mut completed = Vec::new();
        let mut finished = false;
        for event in events {
            match event {
                CompressionEvent::Completed(index, result) => {
                    completed.push((index, result.unwrap()));
                }
                CompressionEvent::Finished { cancelled } => {
                    assert!(!cancelled);
                    finished = true;
                }
                CompressionEvent::Started(_) => {}
            }
        }
        assert!(finished);
        assert_eq!(completed.len(), 12);
        let expected_folder = root.join("vacanze_converted");
        for (_, result) in &completed {
            assert_eq!(result.path.parent(), Some(expected_folder.as_path()));
            assert!(result.path.exists());
        }
    }

    #[test]
    fn skip_if_larger_keeps_original_without_writing_bloated_output() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        // Convertire un piccolo PNG in BMP produce un file più grande.
        let settings = Settings {
            destination: Destination::SameFolder,
            convert_format: true,
            format: OutputFormat::Bmp,
            skip_if_larger: true,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        assert!(result.original_retained);
        assert_eq!(result.path, source.path);
        assert_eq!(result.output_bytes, source.bytes);
        assert!(result.warning.is_some());
        assert!(!dir.path().join("test_compressed.bmp").exists());
    }

    fn source_of(path: PathBuf, format: &str) -> Source {
        let meta = fs::metadata(&path).unwrap();
        Source {
            root: path.parent().unwrap().to_owned(),
            bytes: meta.len(),
            modified: meta.modified().ok(),
            format: format.into(),
            dimensions: [1, 1],
            path,
        }
    }

    fn beside() -> Settings {
        Settings {
            destination: Destination::SameFolder,
            ..Default::default()
        }
    }

    fn photo() -> image::RgbImage {
        image::RgbImage::from_fn(320, 240, |x, y| {
            let noise = ((x * 7919 + y * 104_729) ^ (x * y)) % 23;
            image::Rgb([
                (x / 2 + noise) as u8,
                (y / 2 + noise * 2) as u8,
                ((x + y) / 4 + noise * 3) as u8,
            ])
        })
    }

    #[test]
    fn oversized_webp_is_an_error_and_other_files_continue() {
        let dir = tempfile::tempdir().unwrap();
        let wide = dir.path().join("panorama.png");
        image::RgbImage::new(16_384, 2).save(&wide).unwrap();
        let normal = dir.path().join("normale.png");
        photo().save(&normal).unwrap();
        for compression in [true, false] {
            let settings = Settings {
                compression,
                convert_format: true,
                format: OutputFormat::WebP,
                ..beside()
            };
            let (tx, rx) = std::sync::mpsc::channel();
            let sources = vec![
                source_of(wide.clone(), "Png"),
                source_of(normal.clone(), "Png"),
            ];
            run(sources, settings, tx, Arc::default());
            for event in rx {
                if let CompressionEvent::Completed(index, result) = event {
                    assert_eq!(result.is_err(), index == 0);
                    if let Err(message) = result {
                        assert!(message.contains("16383"), "{message}");
                    }
                }
            }
        }
    }

    #[test]
    fn panics_become_errors() {
        assert!(guarded::<()>(|| panic!("codec")).is_err());
        assert_eq!(guarded(|| Ok(7)).unwrap(), 7);
    }

    #[cfg(unix)]
    #[test]
    fn outputs_have_the_same_permissions_as_ordinary_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        photo().save(&path).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let source = source_of(path.clone(), "Png");
        // `path` è stato creato in modo ordinario: stessa umask, stessi permessi.
        let result = compress(&source, &beside()).unwrap();
        assert_eq!(mode(&result.path), mode(&path));

        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let settings = Settings {
            destination: Destination::Replace,
            convert_format: true,
            format: OutputFormat::Jpeg,
            ..Default::default()
        };
        let result = compress(&source_of(path, "Png"), &settings).unwrap();
        assert_eq!(mode(&result.path), 0o640);
    }

    #[test]
    fn compressing_never_makes_a_file_larger() {
        let dir = tempfile::tempdir().unwrap();
        let photo = DynamicImage::ImageRgb8(photo());
        let gray = DynamicImage::ImageLuma8(photo.to_luma8());
        let mut files = vec![(dir.path().join("grigio.png"), "Png")];
        gray.save(&files[0].0).unwrap();
        for (name, format) in [
            ("a.png", "Png"),
            ("a.bmp", "Bmp"),
            ("a.tiff", "Tiff"),
            ("a.gif", "Gif"),
            ("a.webp", "WebP"),
        ] {
            let path = dir.path().join(name);
            photo.save(&path).unwrap();
            files.push((path, format));
        }
        // Un JPEG già molto compresso, che ricodificato crescerebbe.
        let small = dir.path().join("piccolo.jpg");
        let mut file = fs::File::create(&small).unwrap();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 5)
            .encode_image(&photo)
            .unwrap();
        files.push((small, "Jpeg"));
        for (path, format) in files {
            for quality in [60, 100] {
                let settings = Settings {
                    quality,
                    ..beside()
                };
                let source = source_of(path.clone(), format);
                let result = compress(&source, &settings).unwrap();
                assert!(
                    result.output_bytes <= source.bytes,
                    "{path:?} q{quality}: {} -> {}",
                    source.bytes,
                    result.output_bytes
                );
                assert!(image::open(&result.path).is_ok());
            }
        }
    }

    #[test]
    fn png_at_full_quality_is_lossless_and_lower_quality_is_smaller() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        let gradient = image::RgbImage::from_fn(300, 200, |x, y| {
            image::Rgb([(x * 255 / 299) as u8, (y * 255 / 199) as u8, 90])
        });
        gradient.save(&path).unwrap();
        let source = source_of(path, "Png");
        let convert = |quality| {
            let settings = Settings {
                convert_format: true,
                quality,
                ..beside()
            };
            compress(&source, &settings).unwrap()
        };
        let lossless = convert(100);
        assert_eq!(image::open(&lossless.path).unwrap().to_rgb8(), gradient);
        // Qui la tavolozza peserebbe di più: resta la versione senza perdita.
        assert!(convert(50).output_bytes <= lossless.output_bytes);

        let noisy = dir.path().join("b.png");
        image::RgbImage::from_fn(300, 200, |x, y| {
            let noise =
                (x.wrapping_mul(7919) ^ y.wrapping_mul(104_729)).wrapping_mul(2_654_435_761);
            let shade = |shift: u32| (40 + x / 3 + (noise >> shift) % 12) as u8;
            image::Rgb([shade(8), shade(14), shade(20)])
        })
        .save(&noisy)
        .unwrap();
        let source = source_of(noisy, "Png");
        let size = |quality| {
            let settings = Settings {
                quality,
                ..beside()
            };
            compress(&source, &settings).unwrap().output_bytes
        };
        assert!(size(70) * 2 < size(100));
    }

    fn jpeg_with_gps(path: &Path, quality: u8) -> Source {
        let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend_from_slice(b"\x06\0\0\0\0\0\0\0SECRET-GPS");
        let mut file = fs::File::create(path).unwrap();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, quality);
        encoder.set_exif_metadata(exif).unwrap();
        encoder.encode_image(&photo()).unwrap();
        drop(file);
        source_of(path.to_owned(), "Jpeg")
    }

    fn has_gps(path: &Path) -> bool {
        fs::read(path)
            .unwrap()
            .windows(10)
            .any(|bytes| bytes == b"SECRET-GPS")
    }

    #[test]
    fn plain_copies_respect_the_privacy_option() {
        let dir = tempfile::tempdir().unwrap();
        let source = jpeg_with_gps(&dir.path().join("gps.jpg"), 80);
        for strip_metadata in [true, false] {
            let settings = Settings {
                compression: false,
                strip_metadata,
                ..Default::default()
            };
            let result = compress(&source, &settings).unwrap();
            assert_eq!(has_gps(&result.path), !strip_metadata);
            assert!(result.warning.is_none());
            // Stessi pixel e stesso orientamento, senza ricodifica.
            let decode = |path: &Path| metadata::decode(path, true).unwrap().0;
            assert_eq!(decode(&result.path), decode(&source.path));
        }
        // Dove i metadati non si possono togliere, l'utente viene avvisato.
        let tiff = dir.path().join("a.tiff");
        photo().save(&tiff).unwrap();
        let settings = Settings {
            compression: false,
            ..Default::default()
        };
        let result = compress(&source_of(tiff, "Tiff"), &settings).unwrap();
        assert!(result.warning.is_some());
    }

    #[test]
    fn kept_originals_lose_their_metadata() {
        for (destination, skip_if_larger) in [
            (Destination::Replace, true),
            (Destination::Replace, false),
            (Destination::SameFolder, true),
            (Destination::SameFolder, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            // Qualità 5 → 95: il risultato ricodificato è sempre più grande.
            let source = jpeg_with_gps(&dir.path().join("gps.jpg"), 5);
            let settings = Settings {
                destination,
                skip_if_larger,
                quality: 95,
                ..Default::default()
            };
            let result = compress(&source, &settings).unwrap();
            assert!(!has_gps(&result.path), "{destination:?} {skip_if_larger}");
            assert!(result.output_bytes < source.bytes);
            assert_eq!(
                result.path == source.path,
                destination == Destination::Replace
            );
        }
        // Con la conversione attiva il file ripulito mantiene la sua estensione.
        let dir = tempfile::tempdir().unwrap();
        let source = jpeg_with_gps(&dir.path().join("gps.jpg"), 5);
        let settings = Settings {
            convert_format: true,
            format: OutputFormat::Bmp,
            skip_if_larger: true,
            ..beside()
        };
        let result = compress(&source, &settings).unwrap();
        assert_eq!(result.path.extension().unwrap(), "jpg");
        assert!(!has_gps(&result.path));
    }

    #[test]
    fn wide_gamut_colors_become_srgb_when_the_profile_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p3.png");
        let p3 = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        let mut encoder = PngEncoder::new(fs::File::create(&path).unwrap());
        encoder.set_icc_profile(p3.clone()).unwrap();
        let pixels = [200u8, 60, 60].repeat(64 * 64);
        encoder
            .write_image(&pixels, 64, 64, image::ExtendedColorType::Rgb8)
            .unwrap();
        let source = source_of(path, "Png");
        for format in OutputFormat::ALL {
            // AVIF non è rileggibile da qui.
            if format == OutputFormat::Avif {
                continue;
            }
            for strip_metadata in [true, false] {
                let settings = Settings {
                    convert_format: true,
                    format,
                    strip_metadata,
                    quality: 100,
                    ..beside()
                };
                let result = compress(&source, &settings).unwrap();
                assert!(result.warning.is_none(), "{format:?}");
                let (image, metadata) = metadata::decode(&result.path, true).unwrap();
                let red = image.to_rgb8().get_pixel(5, 5)[0];
                // Il profilo resta con i valori originali, oppure sparisce e
                // il rosso sale: mai valori P3 senza profilo.
                if metadata.icc.is_some() {
                    assert_eq!(metadata.icc.as_ref(), Some(&p3));
                    assert!(
                        !strip_metadata && red.abs_diff(200) <= 2,
                        "{format:?} {red}"
                    );
                } else {
                    assert!(red > 210, "{format:?} {strip_metadata} {red}");
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn heic_photos_are_imported_and_become_jpeg() {
        let dir = tempfile::tempdir().unwrap();
        // Orientamento 6: la foto 320×240 va mostrata 240×320.
        let jpeg = jpeg_with_gps(&dir.path().join("a.jpg"), 90);
        let heic = dir.path().join("foto.heic");
        let status = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", "heic"])
            .arg(&jpeg.path)
            .arg("--out")
            .arg(&heic)
            .output()
            .unwrap();
        assert!(status.status.success());
        assert!(crate::heic::is_heic(&heic));
        let (image, format, _) = metadata::decode_with_format(&heic, true).unwrap();
        assert_eq!(format, crate::heic::FORMAT);
        assert_eq!((image.width(), image.height()), (240, 320));

        let source = source_of(heic, &format);
        let result = compress(&source, &beside()).unwrap();
        assert_eq!(result.path.extension().unwrap(), "jpg");
        assert_eq!(image::image_dimensions(&result.path).unwrap(), (240, 320));
        // Senza scegliere un formato, l'originale HEIC non viene sostituito.
        let replace = Settings {
            destination: Destination::Replace,
            ..Default::default()
        };
        assert!(compress(&source, &replace).is_err());
        assert!(source.path.exists());
    }

    /// Salva i byte in un file e ne costruisce la sorgente.
    fn source_from(dir: &Path, name: &str, format: &str, bytes: &[u8]) -> Source {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        let meta = fs::metadata(&path).unwrap();
        Source {
            path,
            root: dir.to_owned(),
            bytes: meta.len(),
            modified: meta.modified().ok(),
            format: format.into(),
            dimensions: [0, 0],
        }
    }

    #[test]
    fn resizing_does_not_bleed_the_color_of_invisible_pixels() {
        // Rosso pieno accanto a pixel trasparenti con un verde nascosto.
        let image = image::RgbaImage::from_fn(64, 64, |x, _| {
            if x < 31 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 255, 0, 0])
            }
        });
        let settings = Settings {
            resize: true,
            long_edge: 20,
            ..Default::default()
        };
        for image in [
            DynamicImage::ImageRgba8(image.clone()),
            DynamicImage::ImageRgba16(DynamicImage::ImageRgba8(image).to_rgba16()),
        ] {
            let output = resize(image, &settings).to_rgba8();
            for pixel in output.pixels().filter(|pixel| pixel[3] > 8) {
                assert!(pixel[0] > 240 && pixel[1] < 15, "{pixel:?}");
            }
            assert!(output.pixels().any(|pixel| pixel[3] == 255));
            assert!(output.pixels().any(|pixel| pixel[3] == 0));
        }
    }

    #[test]
    fn metadata_never_survive_when_the_original_cannot_be_cleaned() {
        // JPEG senza marcatore di fine: si decodifica, ma non si può ripulire
        // senza ricodificarlo. Deve vincere la versione ricodificata.
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 5);
        encoder
            .set_exif_metadata(b"II*\0\x08\0\0\0\0\0SECRET".to_vec())
            .unwrap();
        let noise: Vec<u8> = (0..64u32 * 64 * 3)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        encoder
            .encode(&noise, 64, 64, image::ExtendedColorType::Rgb8)
            .unwrap();
        bytes.truncate(bytes.len() - 2);
        let source = source_from(dir.path(), "a.jpg", "Jpeg", &bytes);
        let settings = Settings {
            quality: 100,
            destination: Destination::SameFolder,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        let output = fs::read(result.path).unwrap();
        assert!(!output.windows(6).any(|window| window == b"SECRET"));
        assert!(result.warning.is_none(), "{:?}", result.warning);
    }

    #[test]
    fn color_profile_always_matches_the_saved_pixels() {
        use moxcms::{ColorProfile, DataColorSpace};
        let dir = tempfile::tempdir().unwrap();
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        let gray = ColorProfile::new_gray_with_gamma(1.8).encode().unwrap();
        let gray_rgb = DynamicImage::ImageRgb8(image::RgbImage::from_fn(32, 32, |x, y| {
            image::Rgb([(x * 4 + y) as u8; 3])
        }));
        let gray_alpha =
            DynamicImage::ImageLumaA8(image::GrayAlphaImage::from_fn(32, 32, |x, y| {
                image::LumaA([(x * 4 + y) as u8, 100 + x as u8])
            }));
        for (name, image, icc) in [("rgb.png", gray_rgb, p3), ("la.png", gray_alpha, gray)] {
            let mut bytes = Vec::new();
            let mut encoder = PngEncoder::new(&mut bytes);
            encoder.set_icc_profile(icc).unwrap();
            encoder
                .write_image(image.as_bytes(), 32, 32, image.color().into())
                .unwrap();
            let source = source_from(dir.path(), name, "Png", &bytes);
            for format in [OutputFormat::Png, OutputFormat::Jpeg, OutputFormat::Tiff] {
                let settings = Settings {
                    convert_format: true,
                    format,
                    strip_metadata: false,
                    destination: Destination::SameFolder,
                    ..Default::default()
                };
                let result = compress(&source, &settings).unwrap();
                let (image, metadata) = metadata::decode(&result.path, false).unwrap();
                if let Some(icc) = metadata.icc {
                    let space = ColorProfile::new_from_slice(&icc).unwrap().color_space;
                    let expected = if image.color().has_color() {
                        DataColorSpace::Rgb
                    } else {
                        DataColorSpace::Gray
                    };
                    assert_eq!(space, expected, "{name} {format:?}");
                }
            }
        }
    }

    #[test]
    fn volume_root_still_gets_a_destination_folder() {
        // Schede di memoria su Windows (D:\): la radice non ha un nome.
        let folder = converted_folder(Path::new("/")).unwrap();
        assert!(folder.starts_with("/"));
        assert_eq!(folder.file_name().unwrap(), CONVERTED_FOLDER_SUFFIX);
    }

    #[test]
    fn replacing_a_file_with_itself_leaves_it_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        let settings = Settings {
            quality: 100,
            destination: Destination::Replace,
            ..Default::default()
        };
        // Il primo passaggio ottimizza, il secondo non ha più nulla da fare.
        let first = compress(&source, &settings).unwrap();
        let optimized = source_from(
            dir.path(),
            "ottimizzata.png",
            "Png",
            &fs::read(first.path).unwrap(),
        );
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(&optimized.path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let optimized = Source {
            modified: Some(old),
            ..optimized
        };
        let result = compress(&optimized, &settings).unwrap();
        assert_eq!(result.path, optimized.path);
        assert_eq!(fs::metadata(&result.path).unwrap().modified().unwrap(), old);
    }

    #[test]
    fn jpeg_keeps_halftones_and_stays_small_on_photos() {
        let dir = tempfile::tempdir().unwrap();
        // Metà retino a un pixel, metà sfumatura.
        let image = image::GrayImage::from_fn(256, 128, |x, y| {
            image::Luma([if x >= 128 {
                x as u8
            } else if (x * 7 + y * 5) % 11 < 1 + y / 14 {
                255
            } else {
                0
            }])
        });
        let path = dir.path().join("retino.png");
        image.save(&path).unwrap();
        let source = source_from(dir.path(), "retino.png", "Png", &fs::read(&path).unwrap());
        let settings = Settings {
            convert_format: true,
            format: OutputFormat::Jpeg,
            quality: 40,
            destination: Destination::SameFolder,
            ..Default::default()
        };
        let result = compress(&source, &settings).unwrap();
        let output = fs::read(result.path).unwrap();
        let error = worst_tile_error(image.as_raw(), 256, &output);
        assert!(error < 20.0, "errore {error}");
        // Le immagini normali non fanno scattare il ripiego.
        let photo = image::GrayImage::from_fn(256, 128, |x, y| image::Luma([(x / 2 + y) as u8]));
        photo.save(&path).unwrap();
        let source = source_from(dir.path(), "retino.png", "Png", &fs::read(&path).unwrap());
        let smooth = compress(&source, &settings).unwrap();
        assert!(smooth.output_bytes < 1500, "{}", smooth.output_bytes);
    }
}
