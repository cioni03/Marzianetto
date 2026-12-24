//! Recupero di immagini da pagine web: estrazione degli URL da tutte le
//! posizioni dell'HTML, riconoscimento delle varianti in alta risoluzione
//! dei CDN, verifica con richieste parziali, download concorrente e, in
//! modalità sito, crawler BFS che rispetta robots.txt.

use crate::{
    compressor::{guarded, output_temp},
    i18n,
};
use anyhow::{bail, Context, Result};
use image::RgbaImage;
use regex::Regex;
use scraper::{Html, Selector};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
        Arc, Condvar, LazyLock, Mutex,
    },
    time::{Duration, Instant},
};
use ureq::ResponseExt;
use url::Url;

/// User-Agent di browser puro, senza suffissi: alcuni WAF rispondono 403
/// proprio agli identificativi di applicazione.
pub const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/137.0.0.0 Safari/537.36";
const ACCEPT_LANGUAGE: &str = "it-IT,it;q=0.9,en;q=0.8";
const ACCEPT_HTML: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
const ACCEPT_IMAGE: &str = "image/avif,image/webp,image/png,image/svg+xml,image/*,*/*;q=0.8";
/// Primi 256 KiB di ogni immagine: bastano per decodificare l'intestazione
/// e spesso contengono l'intera foto.
const PARTIAL_BYTES: u64 = 256 * 1024;
/// Worker paralleli per verifica, download e pagine del crawler.
const WORKERS: usize = 4;
/// Limite di sicurezza per il corpo di una pagina HTML.
const PAGE_LIMIT: u64 = 5 * 1024 * 1024;

/// Immagine individuata in una pagina e verificata con una richiesta parziale.
#[derive(Clone)]
pub struct WebImage {
    /// URL che ha risposto alla verifica: è quello da scaricare.
    pub url: Url,
    /// Variante non usata (miniatura o originale): tentata se il download fallisce.
    pub alternate: Option<Url>,
    /// Pagina di provenienza, usata come Referer.
    pub page: Url,
    pub bytes: u64,
    pub dimensions: [u32; 2],
    pub format: String,
    /// Miniatura decodificata dai primi byte, quando bastano.
    pub preview: Option<RgbaImage>,
    /// Sottocartella di destinazione associata al link di origine (presente
    /// quando si analizzano più link contemporaneamente).
    pub folder: Option<String>,
}

pub enum ScanEvent {
    Status(String),
    Image(Box<WebImage>),
    Finished,
    Error(String),
}

pub enum DownloadEvent {
    Saved(PathBuf),
    Error(String),
    Finished { cancelled: bool },
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub crawl_site: bool,
    pub max_pages: u32,
    pub min_kb: u64,
    pub min_width: u32,
    pub min_height: u32,
}

/// Cartella di destinazione predefinita per i download dal web.
pub fn default_download_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|dirs| dirs.download_dir().map(Path::to_path_buf))
        .unwrap_or_else(std::env::temp_dir)
        .join("marzianetto-web")
}

fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        // I codici 4xx/5xx servono a decidere il ripiego sulla miniatura.
        .http_status_as_error(false)
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent(USER_AGENT)
        .build();
    ureq::Agent::new_with_config(config)
}

fn request(
    agent: &ureq::Agent,
    url: &Url,
    accept: &str,
    referer: Option<&Url>,
    range: Option<String>,
) -> Result<ureq::http::Response<ureq::Body>> {
    let mut request = agent
        .get(url.as_str())
        .header("Accept", accept)
        .header("Accept-Language", ACCEPT_LANGUAGE);
    if let Some(referer) = referer {
        request = request.header("Referer", referer.as_str());
    }
    if let Some(range) = range {
        request = request.header("Range", range);
    }
    request
        .call()
        .with_context(|| i18n::fill(i18n::tr().web_err_request, &[&url]))
}

fn read_body(response: &mut ureq::http::Response<ureq::Body>, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit)
        .read_to_end(&mut bytes)
        .context(i18n::tr().web_err_read)?;
    Ok(bytes)
}

fn header(response: &ureq::http::Response<ureq::Body>, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_ascii_lowercase)
}

/// Scarica una pagina HTML e restituisce anche l'indirizzo finale dopo gli
/// eventuali redirect: è quello su cui si risolvono i collegamenti relativi.
/// Il crawler accetta solo risposte text/html.
fn fetch_page(agent: &ureq::Agent, url: &Url) -> Result<(String, Url)> {
    let mut response = request(agent, url, ACCEPT_HTML, None, None)?;
    let status = response.status().as_u16();
    if status >= 400 {
        bail!("HTTP {status}");
    }
    let content_type = header(&response, "content-type").unwrap_or_default();
    if !content_type.starts_with("text/html") {
        bail!(i18n::fill(i18n::tr().web_err_not_html, &[&content_type]));
    }
    let landed = Url::parse(&response.get_uri().to_string()).unwrap_or_else(|_| url.clone());
    let bytes = read_body(&mut response, PAGE_LIMIT)?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), landed))
}

/// Base dei collegamenti relativi: <base href> se presente, altrimenti la pagina.
fn link_base(document: &Html, page: &Url) -> Url {
    static BASE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("base[href]").unwrap());
    document
        .select(&BASE)
        .next()
        .and_then(|element| element.value().attr("href"))
        .and_then(|href| page.join(href).ok())
        .unwrap_or_else(|| page.clone())
}

// ---------------------------------------------------------------------------
// Estrazione
// ---------------------------------------------------------------------------

/// URL immagine trovato in una pagina, con la variante in alta risoluzione
/// da provare per prima e la pagina di provenienza per il Referer.
#[derive(Debug, Clone)]
struct Candidate {
    primary: Url,
    fallback: Option<Url>,
    page: Url,
}

/// Candidati già raccolti: URL a dimensione piena → posizione nell'elenco.
type Seen = HashMap<String, usize>;

fn push_candidate(
    candidates: &mut Vec<Candidate>,
    seen: &mut Seen,
    raw: &str,
    base: &Url,
    page: &Url,
) {
    let raw = raw.trim();
    if raw.is_empty() {
        return;
    }
    // Risolve i percorsi relativi e scarta data:, blob: e schemi non http.
    let Ok(absolute) = base.join(raw) else {
        return;
    };
    if !matches!(absolute.scheme(), "http" | "https") {
        return;
    }
    let full = full_size(&absolute);
    if let Some(&index) = seen.get(full.as_str()) {
        // Stessa foto in un'altra misura: se l'originale non fosse
        // disponibile, si ripiega sulla variante più grande.
        let known = &mut candidates[index];
        let better = known
            .fallback
            .as_ref()
            .is_none_or(|current| declared_area(&absolute) > declared_area(current));
        if absolute != full && better {
            known.fallback = Some(absolute);
        }
        return;
    }
    seen.insert(full.to_string(), candidates.len());
    if full == absolute {
        candidates.push(Candidate {
            primary: absolute,
            fallback: None,
            page: page.clone(),
        });
    } else {
        candidates.push(Candidate {
            primary: full,
            fallback: Some(absolute),
            page: page.clone(),
        });
    }
}

/// Raccoglie gli URL delle immagini da tutte le posizioni in cui possono
/// nascondersi: <img> con gli attributi di lazy-loading, srcset/data-srcset
/// su <img> e <picture><source>, i <a> che puntano a file immagine, i
/// background-image CSS (attributi style e blocchi <style>) e i meta
/// og:image/twitter:image.
fn collect_from_html(html: &str, page: &Url, candidates: &mut Vec<Candidate>, seen: &mut Seen) {
    static IMG: LazyLock<Selector> = LazyLock::new(|| Selector::parse("img").unwrap());
    static SOURCE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("source").unwrap());
    static ANCHOR: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a[href]").unwrap());
    static STYLED: LazyLock<Selector> = LazyLock::new(|| Selector::parse("[style]").unwrap());
    static STYLE_BLOCK: LazyLock<Selector> = LazyLock::new(|| Selector::parse("style").unwrap());
    static META: LazyLock<Selector> = LazyLock::new(|| Selector::parse("meta").unwrap());
    static VIDEO: LazyLock<Selector> = LazyLock::new(|| Selector::parse("video[poster]").unwrap());
    static LINK_IMG: LazyLock<Selector> =
        LazyLock::new(|| Selector::parse(r#"link[rel="image_src"][href]"#).unwrap());

    let document = Html::parse_document(html);
    let base = &link_base(&document, page);

    for element in document.select(&IMG) {
        for attribute in [
            "src",
            "data-src",
            "data-original",
            "data-lazy-src",
            "data-lazy",
            "data-echo",
            "data-src-retina",
            "data-hi-res-src",
            "data-full-url",
            "data-image",
        ] {
            if let Some(value) = element.value().attr(attribute) {
                push_candidate(candidates, seen, value, base, page);
            }
        }
        for attribute in ["srcset", "data-srcset", "data-lazy-srcset"] {
            if let Some(url) = element.value().attr(attribute).and_then(best_srcset) {
                push_candidate(candidates, seen, &url, base, page);
            }
        }
    }
    for element in document.select(&SOURCE) {
        for attribute in ["srcset", "data-srcset", "data-lazy-srcset"] {
            if let Some(url) = element.value().attr(attribute).and_then(best_srcset) {
                push_candidate(candidates, seen, &url, base, page);
            }
        }
    }
    for element in document.select(&VIDEO) {
        if let Some(poster) = element.value().attr("poster") {
            push_candidate(candidates, seen, poster, base, page);
        }
    }
    for element in document.select(&LINK_IMG) {
        if let Some(href) = element.value().attr("href") {
            push_candidate(candidates, seen, href, base, page);
        }
    }
    for element in document.select(&ANCHOR) {
        if let Some(href) = element.value().attr("href") {
            if looks_like_image(href) {
                push_candidate(candidates, seen, href, base, page);
            }
        }
    }
    for element in document.select(&STYLED) {
        if let Some(style) = element.value().attr("style") {
            for url in css_urls(style) {
                push_candidate(candidates, seen, &url, base, page);
            }
        }
    }
    for element in document.select(&STYLE_BLOCK) {
        let css = element.text().collect::<String>();
        for url in css_urls(&css) {
            push_candidate(candidates, seen, &url, base, page);
        }
    }
    for element in document.select(&META) {
        let value = element.value();
        let name = value
            .attr("property")
            .or_else(|| value.attr("name"))
            .unwrap_or_default();
        if matches!(
            name,
            "og:image" | "og:image:secure_url" | "twitter:image" | "twitter:image:src"
        ) {
            if let Some(content) = value.attr("content") {
                push_candidate(candidates, seen, content, base, page);
            }
        }
    }
}

/// Sceglie sempre il candidato col descriptor più alto: prima la larghezza
/// in pixel ("foto.jpg 1920w"), poi la densità ("foto.jpg 2x").
/// Supporta anche URL con virgole interne (es. trasformazioni Cloudinary/Imgix).
pub fn best_srcset(srcset: &str) -> Option<String> {
    let mut best: Option<(f64, bool, &str)> = None;
    let mut rest = srcset;
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            break;
        }
        // L'URL termina al primo spazio bianco (o a una virgola finale se non ha descriptor).
        let url_end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let raw_url = &rest[..url_end];
        let (url, has_trailing_comma) = match raw_url.strip_suffix(',') {
            Some(trimmed) => (trimmed, true),
            None => (raw_url, false),
        };
        rest = &rest[url_end..];
        let descriptor = if has_trailing_comma {
            "1x"
        } else {
            let desc_end = rest.find(',').unwrap_or(rest.len());
            let desc = rest[..desc_end].trim();
            rest = if desc_end < rest.len() {
                &rest[desc_end + 1..]
            } else {
                ""
            };
            if desc.is_empty() {
                "1x"
            } else {
                desc.split_whitespace().next().unwrap_or("1x")
            }
        };
        if url.is_empty() {
            continue;
        }
        let (value, is_width) = if let Some(width) = descriptor.strip_suffix('w') {
            match width.parse::<f64>() {
                Ok(value) => (value, true),
                Err(_) => continue,
            }
        } else if let Some(density) = descriptor.strip_suffix('x') {
            match density.parse::<f64>() {
                Ok(value) => (value, false),
                Err(_) => continue,
            }
        } else {
            continue;
        };
        // Nelle liste miste i descriptor "w" battono gli "x".
        let better = match best {
            None => true,
            Some((_, best_width, _)) if best_width != is_width => is_width,
            Some((best_value, _, _)) => value > best_value,
        };
        if better {
            best = Some((value, is_width, url));
        }
    }
    best.map(|(_, _, url)| url.to_string())
}

/// Estrae gli URL dai riferimenti url(...) di un frammento CSS. Le virgolette
/// sono opzionali: il crate `regex` non supporta i backreference per
/// verificarne la coppia.
fn css_urls(css: &str) -> Vec<String> {
    static URL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"url\(\s*['"]?([^'")]+)['"]?\s*\)"#).unwrap());
    URL.captures_iter(css)
        .map(|captures| captures[1].to_string())
        .collect()
}

/// Riconosce un collegamento diretto a un file immagine dall'estensione del
/// percorso (ignora query e frammento), con la stessa lista dell'import.
pub fn looks_like_image(href: &str) -> bool {
    let path = href.split(['?', '#']).next().unwrap_or(href);
    let file = path.rsplit('/').next().unwrap_or(path);
    crate::importer::supported(Path::new(file))
}

// ---------------------------------------------------------------------------
// Alta risoluzione
// ---------------------------------------------------------------------------

/// Ricostruisce l'URL dell'originale da una miniatura del CDN: rimuove i
/// suffissi con le dimensioni in fondo al nome file (WordPress "-300x200.jpg"
/// e "-scaled", Shopify "_1024x1024_crop_center@2x") e i parametri di
/// trasformazione della query (?w=&h=&fit=&resize=&quality=). Una misura in
/// mezzo al nome ("mare_1920x1080_alba.jpg") fa parte del nome: toglierla
/// confonderebbe foto diverse. Restituisce None quando l'URL è già pieno.
pub fn upgraded(url: &Url) -> Option<Url> {
    static SCALED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-scaled$").unwrap());
    static SIZED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[-_]\d+x\d+(?:_crop_(?:center|top|bottom|left|right))?(?:@\dx)?$").unwrap()
    });
    const SIZE_PARAMS: [&str; 7] = ["w", "h", "width", "height", "fit", "resize", "quality"];
    // Da sole sono ambigue: "?s=1" o "?q=3" può indicare quale foto mostrare.
    const WEAK_PARAMS: [&str; 2] = ["q", "s"];

    let mut result = url.clone();
    let mut changed = false;

    let path = result.path().to_string();
    if let Some((directory, file)) = path.rsplit_once('/') {
        if let Some((stem, extension)) = file.rsplit_once('.') {
            let mut stem = stem.to_string();
            for _ in 0..2 {
                for pattern in [&*SCALED, &*SIZED] {
                    let stripped = pattern.replace_all(&stem, "").to_string();
                    if stripped != stem && !stripped.is_empty() {
                        stem = stripped;
                        changed = true;
                    }
                }
            }
            if changed {
                let file = format!("{stem}.{extension}");
                let joined = if directory.is_empty() {
                    format!("/{file}")
                } else {
                    format!("{directory}/{file}")
                };
                result.set_path(&joined);
            }
        }
    }

    if let Some(query) = url.query() {
        let key_of = |pair: &str| pair.split('=').next().unwrap_or("").to_ascii_lowercase();
        let resized = query
            .split('&')
            .any(|pair| SIZE_PARAMS.contains(&key_of(pair).as_str()));
        let mut kept: Vec<&str> = Vec::new();
        let mut dropped = false;
        for pair in query.split('&') {
            let key = key_of(pair);
            if SIZE_PARAMS.contains(&key.as_str())
                || (resized && WEAK_PARAMS.contains(&key.as_str()))
            {
                dropped = true;
            } else {
                kept.push(pair);
            }
        }
        if dropped {
            if kept.is_empty() {
                result.set_query(None);
            } else {
                result.set_query(Some(&kept.join("&")));
            }
            changed = true;
        }
    }
    changed.then_some(result)
}

/// Area in pixel dichiarata dall'URL (nome file o parametri), 0 se assente.
fn declared_area(url: &Url) -> u64 {
    static SIZE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[-_](\d+)x(\d+)").unwrap());
    let number = |text: &str| text.parse::<u64>().unwrap_or(0);
    let named = SIZE
        .captures_iter(url.path())
        .last()
        .map_or(0, |size| number(&size[1]).saturating_mul(number(&size[2])));
    let side = |names: [&str; 2]| {
        url.query_pairs()
            .find(|(key, _)| names.contains(&key.to_ascii_lowercase().as_str()))
            .map_or(0, |(_, value)| number(&value))
    };
    let (width, height) = (side(["w", "width"]), side(["h", "height"]));
    // Con un solo lato noto si presume un quadrato: basta per confrontare.
    let queried = match (width, height) {
        (0, side) | (side, 0) => side.saturating_mul(side),
        _ => width.saturating_mul(height),
    };
    named.max(queried)
}

/// Chiave di deduplicazione: la forma a dimensione piena, così la miniatura
/// e l'originale della stessa foto collassano in una sola voce.
pub fn full_size(url: &Url) -> Url {
    upgraded(url).unwrap_or_else(|| url.clone())
}

// ---------------------------------------------------------------------------
// Verifica con richiesta parziale
// ---------------------------------------------------------------------------

struct Partial {
    status: u16,
    content_type: Option<String>,
    total: Option<u64>,
    bytes: Vec<u8>,
}

/// GET parziale con header Range: alcuni server rifiutano HEAD e i primi
/// byte servono comunque per decodificare l'intestazione dell'immagine.
fn fetch_partial(agent: &ureq::Agent, url: &Url, referer: &Url) -> Result<Partial> {
    let range = format!("bytes=0-{}", PARTIAL_BYTES - 1);
    let mut response = request(agent, url, ACCEPT_IMAGE, Some(referer), Some(range))?;
    let status = response.status().as_u16();
    if status >= 400 {
        return Ok(Partial {
            status,
            content_type: None,
            total: None,
            bytes: Vec::new(),
        });
    }
    let content_type = header(&response, "content-type");
    let total = if status == 206 {
        // Content-Range: "bytes 0-N/TOT"
        response
            .headers()
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            .and_then(content_range_total)
    } else {
        response.body().content_length()
    };
    let bytes = read_body(&mut response, PARTIAL_BYTES)?;
    // Senza Content-Length (200 a blocchi): se la lettura è giunta a EOF
    // prima del limite, la dimensione totale è nota comunque.
    let total =
        total.or_else(|| (bytes.len() < PARTIAL_BYTES as usize).then_some(bytes.len() as u64));
    Ok(Partial {
        status,
        content_type,
        total,
        bytes,
    })
}

fn content_range_total(value: &str) -> Option<u64> {
    value.split('/').nth(1)?.trim().parse().ok()
}

/// Decodifica solo l'intestazione dell'immagine per ricavarne formato e
/// risoluzione, con gli stessi limiti dell'import dal disco. Scartati i
/// formati che la pipeline non sa trattare (SVG, AVIF, …).
fn image_header(bytes: &[u8]) -> Option<(String, [u32; 2])> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    if !matches!(
        format,
        image::ImageFormat::Jpeg
            | image::ImageFormat::Png
            | image::ImageFormat::WebP
            | image::ImageFormat::Gif
            | image::ImageFormat::Bmp
            | image::ImageFormat::Tiff
    ) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32_768);
    limits.max_image_height = Some(32_768);
    reader.limits(limits);
    let (width, height) = reader.into_dimensions().ok()?;
    Some((format!("{format:?}"), [width, height]))
}

/// Miniatura "best effort" dai primi byte: decodifica solo quando il
/// contenuto è completo (le immagini maggiori di 256 KiB restano senza
/// anteprima e la griglia mostra le dimensioni).
fn decode_preview(bytes: &[u8]) -> Option<RgbaImage> {
    image::load_from_memory(bytes)
        .ok()
        .map(|image| image.thumbnail(480, 360).to_rgba8())
}

/// Impronta digitale per la deduplicazione: due voci con identici
/// dimensioni, peso e byte iniziali sono la stessa foto servita da URL diversi.
/// Il contenuto serve perché due BMP della stessa misura pesano sempre uguale.
type Fingerprint = (u32, u32, u64, u64);

/// Verifica un URL: None se non risponde con un'immagine utilizzabile (errore
/// HTTP, ma anche una pagina HTML restituita al posto del file mancante).
fn probe_url(
    agent: &ureq::Agent,
    url: &Url,
    page: &Url,
) -> Result<Option<(Partial, String, [u32; 2])>> {
    let partial = fetch_partial(agent, url, page)?;
    if partial.status >= 400 {
        return Ok(None);
    }
    if let Some(content_type) = &partial.content_type {
        let allowed = content_type.starts_with("image/")
            || content_type.starts_with("application/octet-stream")
            || content_type.starts_with("binary/octet-stream");
        if !allowed || content_type.contains("svg") {
            return Ok(None);
        }
    }
    Ok(image_header(&partial.bytes).map(|(format, dimensions)| (partial, format, dimensions)))
}

fn probe_candidate(
    agent: &ureq::Agent,
    candidate: &Candidate,
    options: &ScanOptions,
    fingerprints: &Mutex<HashSet<Fingerprint>>,
    folder: Option<&str>,
) -> Result<Option<WebImage>> {
    let first = probe_url(agent, &candidate.primary, &candidate.page);
    let (found, used) = match (first, &candidate.fallback) {
        (Ok(Some(found)), _) => (Some(found), &candidate.primary),
        // L'originale è solo un'ipotesi: qualunque problema porta alla miniatura.
        (_, Some(fallback)) => (probe_url(agent, fallback, &candidate.page)?, fallback),
        (first, None) => (first?, &candidate.primary),
    };
    let used = used.clone();
    let Some((partial, format, dimensions)) = found else {
        return Ok(None);
    };
    // Su risposte 200 chunked senza Content-Length, usa i byte già letti come limite inferiore.
    let total = partial.total.unwrap_or(partial.bytes.len() as u64);
    if options.min_kb > 0 && total < options.min_kb.saturating_mul(1024) {
        return Ok(None);
    }
    if options.min_width > 0 && dimensions[0] < options.min_width {
        return Ok(None);
    }
    if options.min_height > 0 && dimensions[1] < options.min_height {
        return Ok(None);
    }
    {
        let mut seen = fingerprints.lock().unwrap();
        let content = hash_of(&partial.bytes);
        if !seen.insert((dimensions[0], dimensions[1], total, content)) {
            return Ok(None);
        }
    }
    let alternate = if used == candidate.primary {
        candidate.fallback.clone()
    } else {
        Some(candidate.primary.clone())
    };
    Ok(Some(WebImage {
        url: used,
        alternate,
        page: candidate.page.clone(),
        bytes: total,
        dimensions,
        format,
        preview: decode_preview(&partial.bytes),
        folder: folder.map(str::to_string),
    }))
}

// ---------------------------------------------------------------------------
// Concorrenza
// ---------------------------------------------------------------------------

/// Piccolo pool di worker: estrae i lavori da una coda protetta da mutex,
/// con una condvar per il termine coordinato e l'annullamento immediato.
fn pool<T, F>(jobs: Vec<T>, cancel: &Arc<AtomicBool>, task: F)
where
    T: Send + 'static,
    F: Fn(T) + Send + Sync + 'static,
{
    let shared = Arc::new((Mutex::new((VecDeque::from(jobs), 0usize)), Condvar::new()));
    let task = Arc::new(task);
    let mut handles = Vec::new();
    for _ in 0..WORKERS {
        let shared = Arc::clone(&shared);
        let cancel = Arc::clone(cancel);
        let task = Arc::clone(&task);
        handles.push(std::thread::spawn(move || loop {
            let job = {
                let mut guard = shared.0.lock().unwrap();
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        guard.0.clear();
                        drop(guard);
                        shared.1.notify_all();
                        return;
                    }
                    if let Some(job) = guard.0.pop_front() {
                        guard.1 += 1;
                        break job;
                    }
                    if guard.1 == 0 {
                        drop(guard);
                        shared.1.notify_all();
                        return;
                    }
                    guard = shared.1.wait(guard).unwrap();
                }
            };
            task(job);
            shared.0.lock().unwrap().1 -= 1;
            shared.1.notify_all();
        }));
    }
    for handle in handles {
        let _ = handle.join();
    }
}

// ---------------------------------------------------------------------------
// Download
// ---------------------------------------------------------------------------

/// Scarica le immagini selezionate in `dir` con quattro worker paralleli.
/// I nomi file arrivano dall'URL e vengono deduplicati come "nome (2).jpg".
pub fn download(
    images: Vec<WebImage>,
    dir: &Path,
    cancel: &Arc<AtomicBool>,
    tx: SyncSender<DownloadEvent>,
) {
    if let Err(err) = fs::create_dir_all(dir) {
        let folder = i18n::fill(i18n::tr().web_err_folder, &[&dir.display()]);
        let _ = tx.send(DownloadEvent::Error(format!("{folder}: {err:#}")));
        let _ = tx.send(DownloadEvent::Finished { cancelled: false });
        return;
    }
    let agent = Arc::new(agent());
    let dir = dir.to_path_buf();
    let worker_tx = tx.clone();
    pool(images, cancel, move |image| {
        match guarded(|| download_one(&agent, &image, &dir)) {
            Ok(path) => {
                let _ = worker_tx.send(DownloadEvent::Saved(path));
            }
            Err(err) => {
                let _ = worker_tx.send(DownloadEvent::Error(format!("{}: {err:#}", image.url)));
            }
        }
    });
    let _ = tx.send(DownloadEvent::Finished {
        cancelled: cancel.load(Ordering::Relaxed),
    });
}

fn download_one(agent: &ureq::Agent, image: &WebImage, dir: &Path) -> Result<PathBuf> {
    // Prova prima l'URL "upgradato"; su errori di rete o 4xx/5xx ricade
    // sull'altro.
    let fetch = |url| request(agent, url, ACCEPT_IMAGE, Some(&image.page), None);
    let first = fetch(&image.url);
    let failed = !matches!(&first, Ok(response) if response.status().as_u16() < 400);
    let mut response = match &image.alternate {
        Some(alternate) if failed => fetch(alternate)?,
        _ => first?,
    };
    if response.status().as_u16() >= 400 {
        bail!("HTTP {}", response.status().as_u16());
    }
    let target_dir = match &image.folder {
        Some(folder) => dir.join(folder),
        None => dir.to_path_buf(),
    };
    fs::create_dir_all(&target_dir)
        .with_context(|| i18n::fill(i18n::tr().web_err_folder, &[&target_dir.display()]))?;
    let content_type = header(&response, "content-type");
    let (stem, extension) = file_parts(&image.url, &image.format, content_type.as_deref());
    let mut temp = output_temp(&target_dir)
        .with_context(|| i18n::fill(i18n::tr().web_err_folder, &[&target_dir.display()]))?;
    std::io::copy(&mut response.body_mut().as_reader(), temp.as_file_mut())
        .with_context(|| i18n::fill(i18n::tr().web_err_download, &[&image.url]))?;
    temp.as_file().sync_all()?;
    persist_with_numbering(temp, &target_dir, &stem, &extension)
}

/// Persistenza senza sovrascrittura, con rinomina "nome (2).jpg".
fn persist_with_numbering(
    mut temp: tempfile::NamedTempFile,
    dir: &Path,
    stem: &str,
    extension: &str,
) -> Result<PathBuf> {
    for index in 0..10_000 {
        let candidate = if index == 0 {
            dir.join(format!("{stem}.{extension}"))
        } else {
            // La numerazione riprende quella delle prenotazioni: "nome (2).jpg".
            dir.join(format!("{stem} ({}).{extension}", index + 1))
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

/// Nome file unico nella sessione di download: "foto.jpg", "foto (2).jpg", …
#[cfg(test)]
fn unique_file_name(stem: &str, extension: &str, taken: &mut HashSet<String>) -> String {
    let base = format!("{stem}.{extension}");
    if taken.insert(base.clone()) {
        return base;
    }
    for index in 2..10_000 {
        let candidate = format!("{stem} ({index}).{extension}");
        if taken.insert(candidate.clone()) {
            return candidate;
        }
    }
    "immagine.bin".into()
}

/// Nome file dall'ultimo segmento dell'URL, ripulito dai caratteri
/// problematici; l'estensione arriva dall'URL quando è credibile, altrimenti
/// dal formato decodificato durante la verifica.
fn file_parts(url: &Url, format: &str, content_type: Option<&str>) -> (String, String) {
    let segment = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .unwrap_or_default();
    let decoded = percent_encoding::percent_decode_str(segment).decode_utf8_lossy();
    let (stem, extension) = match decoded.rsplit_once('.') {
        Some((stem, extension)) if looks_like_image(&decoded) => {
            (stem.to_string(), extension.to_ascii_lowercase())
        }
        _ => (
            decoded.to_string(),
            extension_for(format, content_type).to_string(),
        ),
    };
    let mut stem: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    stem.truncate(120);
    let mut stem = stem.trim_matches(['.', '-']).to_string();
    if stem.is_empty() {
        stem = format!("immagine-{:x}", url_hash(url));
    }
    (stem, extension)
}

fn extension_for(format: &str, content_type: Option<&str>) -> &'static str {
    match format {
        "Jpeg" => "jpg",
        "Png" => "png",
        "WebP" => "webp",
        "Bmp" => "bmp",
        "Gif" => "gif",
        "Tiff" => "tiff",
        _ => match content_type.unwrap_or_default() {
            "image/jpeg" | "image/jpg" => "jpg",
            "image/png" => "png",
            "image/webp" => "webp",
            "image/gif" => "gif",
            "image/bmp" => "bmp",
            "image/tiff" => "tiff",
            _ => "img",
        },
    }
}

fn url_hash(url: &Url) -> u64 {
    hash_of(url.as_str())
}

fn hash_of(value: impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

// ---------------------------------------------------------------------------
// Crawler e robots.txt
// ---------------------------------------------------------------------------

/// Regole di robots.txt per il nostro User-Agent (o il gruppo "*").
pub struct Robots {
    rules: Vec<Rule>,
    disallow_all: bool,
    crawl_delay: Option<Duration>,
}

struct Rule {
    allow: bool,
    pattern: String,
}

impl Rule {
    fn new(allow: bool, pattern: &str) -> Self {
        Self {
            allow,
            pattern: pattern.to_string(),
        }
    }

    /// '*' è un jolly, '$' finale ancora la fine del percorso. Il confronto è
    /// diretto, senza espressioni regolari: robots.txt arriva dalla rete e un
    /// modello enorme non deve poter esaurire memoria o far fallire l'analisi.
    fn matches(&self, target: &str) -> bool {
        let (body, anchored) = match self.pattern.strip_suffix('$') {
            Some(body) => (body, true),
            None => (self.pattern.as_str(), false),
        };
        let mut parts = body.split('*');
        let Some(mut rest) = target.strip_prefix(parts.next().unwrap_or_default()) else {
            return false;
        };
        let parts: Vec<&str> = parts.collect();
        let Some((last, middle)) = parts.split_last() else {
            return !anchored || rest.is_empty();
        };
        for part in middle {
            match rest.find(part) {
                Some(at) => rest = &rest[at + part.len()..],
                None => return false,
            }
        }
        if anchored {
            rest.ends_with(last)
        } else {
            rest.contains(last)
        }
    }
}

impl Robots {
    fn allow_all() -> Self {
        Self {
            rules: Vec::new(),
            disallow_all: false,
            crawl_delay: None,
        }
    }

    /// Analizza robots.txt: gruppi individuati da righe User-agent consecutive,
    /// regole Allow/Disallow con jolly "*" e ancoraggio finale "$".
    pub fn parse(text: &str, user_agent: &str) -> Self {
        let agent = user_agent.to_ascii_lowercase();
        let mut rules = Vec::new();
        let mut crawl_delay = None;
        let mut agents: Vec<String> = Vec::new();
        let mut collecting_agents = true;
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match key.as_str() {
                "user-agent" if collecting_agents => agents.push(value.to_ascii_lowercase()),
                "user-agent" => {
                    agents = vec![value.to_ascii_lowercase()];
                    collecting_agents = true;
                }
                _ if agents.is_empty() => {}
                "disallow" => {
                    collecting_agents = false;
                    if group_applies(&agents, &agent) && !value.is_empty() {
                        rules.push(Rule::new(false, value));
                    }
                }
                "allow" => {
                    collecting_agents = false;
                    if group_applies(&agents, &agent) && !value.is_empty() {
                        rules.push(Rule::new(true, value));
                    }
                }
                "crawl-delay" => {
                    collecting_agents = false;
                    if group_applies(&agents, &agent) {
                        crawl_delay = value
                            .parse::<f64>()
                            .ok()
                            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                            .map(|seconds| Duration::from_secs_f64(seconds.min(60.0)));
                    }
                }
                _ => {}
            }
        }
        Self {
            rules,
            disallow_all: false,
            crawl_delay,
        }
    }

    /// Legge robots.txt dalla radice dell'host: assente (404) permette tutto,
    /// 401/403 vieta tutto, gli altri errori permettono (RFC 9309).
    fn load(agent: &ureq::Agent, site: &Url) -> Self {
        let mut url = site.clone();
        url.set_path("/robots.txt");
        url.set_query(None);
        url.set_fragment(None);
        let Ok(mut response) = request(agent, &url, ACCEPT_HTML, None, None) else {
            return Self::allow_all();
        };
        match response.status().as_u16() {
            401 | 403 => Self {
                rules: Vec::new(),
                disallow_all: true,
                crawl_delay: None,
            },
            status if status >= 400 => Self::allow_all(),
            _ => {
                let bytes = read_body(&mut response, PAGE_LIMIT).unwrap_or_default();
                Self::parse(&String::from_utf8_lossy(&bytes), USER_AGENT)
            }
        }
    }

    fn allowed(&self, url: &Url) -> bool {
        if self.disallow_all {
            return false;
        }
        let mut target = url.path().to_string();
        if let Some(query) = url.query() {
            target.push('?');
            target.push_str(query);
        }
        // Vince la regola col pattern originale più lungo.
        let mut best: Option<&Rule> = None;
        for rule in &self.rules {
            if rule.matches(&target)
                && best.is_none_or(|current| rule.pattern.len() > current.pattern.len())
            {
                best = Some(rule);
            }
        }
        best.is_none_or(|rule| rule.allow)
    }
}

fn group_applies(agents: &[String], user_agent: &str) -> bool {
    agents
        .iter()
        .any(|candidate| candidate == "*" || user_agent.contains(candidate.as_str()))
}

/// Stesso host e porta: il crawler non lascia il sito di partenza.
fn same_origin(one: &Url, other: &Url) -> bool {
    one.host_str() == other.host_str()
        && one.port_or_known_default() == other.port_or_known_default()
}

/// Collegamenti <a href> dello stesso host, senza frammenti, verso pagine
/// plausibili (non file immagine né scaricabili).
fn page_links(html: &str, page: &Url) -> Vec<Url> {
    static ANCHOR: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a[href]").unwrap());
    let document = Html::parse_document(html);
    let base = link_base(&document, page);
    let mut links = Vec::new();
    for element in document.select(&ANCHOR) {
        let Some(href) = element.value().attr("href") else {
            continue;
        };
        let Ok(mut absolute) = base.join(href) else {
            continue;
        };
        if !matches!(absolute.scheme(), "http" | "https") {
            continue;
        }
        if !same_origin(page, &absolute) || looks_like_image(href) || downloadable(&absolute) {
            continue;
        }
        absolute.set_fragment(None);
        links.push(absolute);
    }
    links
}

fn downloadable(url: &Url) -> bool {
    let file = url.path().rsplit('/').next().unwrap_or_default();
    let Some(extension) = file.rsplit_once('.').map(|(_, extension)| extension) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "pdf"
            | "zip"
            | "rar"
            | "7z"
            | "gz"
            | "tar"
            | "mp3"
            | "mp4"
            | "avi"
            | "mov"
            | "m4a"
            | "wav"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "css"
            | "js"
            | "json"
            | "ico"
    )
}

/// Se l'indirizzo iniziale rimanda a un altro host («sito.it» → «www.sito.it»)
/// il sito da visitare è quello di arrivo, con il suo robots.txt.
fn resolve_start(agent: &ureq::Agent, start: &Url) -> (Url, Robots) {
    let robots = Robots::load(agent, start);
    if robots.allowed(start) {
        if let Ok(response) = request(agent, start, ACCEPT_HTML, None, None) {
            if let Ok(landed) = Url::parse(&response.get_uri().to_string()) {
                if !same_origin(start, &landed) {
                    let robots = Robots::load(agent, &landed);
                    return (landed, robots);
                }
            }
        }
    }
    (start.clone(), robots)
}

/// Attesa a piccoli passi, interrotta appena arriva l'annullamento.
fn sleep_unless(duration: Duration, cancel: &AtomicBool) {
    let end = Instant::now() + duration;
    while !cancel.load(Ordering::Relaxed) {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
}

/// Visita il sito in ampiezza (BFS) partendo dall'URL dato: stesso host,
/// solo risposte text/html, al massimo `max_pages` pagine, quattro fetch
/// paralleli che rispettano robots.txt e l'eventuale Crawl-delay.
fn crawl(
    agent: &ureq::Agent,
    start: &Url,
    max_pages: u32,
    robots: &Arc<Robots>,
    cancel: &Arc<AtomicBool>,
) -> Vec<(Url, String)> {
    struct Shared {
        queue: VecDeque<Url>,
        queued: HashSet<String>,
        started: usize,
        inflight: usize,
    }
    let shared = Arc::new((
        Mutex::new(Shared {
            queue: VecDeque::from([start.clone()]),
            queued: HashSet::from([start.to_string()]),
            started: 0,
            inflight: 0,
        }),
        Condvar::new(),
    ));
    let pages = Arc::new(Mutex::new(Vec::<(Url, String)>::new()));
    let last_request = Arc::new(Mutex::new(Option::<Instant>::None));

    let mut handles = Vec::new();
    for _ in 0..WORKERS {
        let shared = Arc::clone(&shared);
        let pages = Arc::clone(&pages);
        let robots = Arc::clone(robots);
        let last_request = Arc::clone(&last_request);
        let cancel = Arc::clone(cancel);
        let agent = agent.clone();
        handles.push(std::thread::spawn(move || loop {
            let url = {
                let mut guard = shared.0.lock().unwrap();
                loop {
                    if cancel.load(Ordering::Relaxed) || guard.started >= max_pages as usize {
                        guard.queue.clear();
                        drop(guard);
                        shared.1.notify_all();
                        return;
                    }
                    if let Some(url) = guard.queue.pop_front() {
                        guard.started += 1;
                        guard.inflight += 1;
                        break url;
                    }
                    if guard.inflight == 0 {
                        drop(guard);
                        shared.1.notify_all();
                        return;
                    }
                    guard = shared.1.wait(guard).unwrap();
                }
            };
            if !robots.allowed(&url) {
                let mut guard = shared.0.lock().unwrap();
                guard.started = guard.started.saturating_sub(1);
                guard.inflight -= 1;
                drop(guard);
                shared.1.notify_all();
                continue;
            }
            if let Some(delay) = robots.crawl_delay {
                // Il lock trattenuto durante l'attesa distanzia tutte le
                // richieste del sito, come chiede Crawl-delay.
                let mut last = last_request.lock().unwrap();
                if let Some(previous) = *last {
                    let elapsed = previous.elapsed();
                    if elapsed < delay {
                        sleep_unless(delay - elapsed, &cancel);
                    }
                }
                *last = Some(Instant::now());
            }
            // Dopo un'attesa l'analisi può essere stata annullata: nessuna
            // nuova richiesta, il ciclo si chiude al giro successivo.
            if cancel.load(Ordering::Relaxed) {
                shared.0.lock().unwrap().inflight -= 1;
                shared.1.notify_all();
                continue;
            }
            // Un redirect può uscire dal sito, finire su una pagina vietata
            // da robots.txt o tornare su una già vista.
            // `guarded`: un panic del parser non deve lasciare gli altri
            // worker in attesa per sempre.
            let visited = guarded(|| {
                let (html, landed) = fetch_page(&agent, &url)?;
                let links = page_links(&html, &landed);
                Ok((html, landed, links))
            });
            if let Ok((html, landed, links)) = visited {
                let fresh = landed == url
                    || (same_origin(&url, &landed)
                        && robots.allowed(&landed)
                        && shared.0.lock().unwrap().queued.insert(landed.to_string()));
                if fresh {
                    for link in links {
                        let mut guard = shared.0.lock().unwrap();
                        if guard.queued.insert(link.to_string()) {
                            guard.queue.push_back(link);
                        }
                    }
                    pages.lock().unwrap().push((landed, html));
                }
            }
            shared.0.lock().unwrap().inflight -= 1;
            shared.1.notify_all();
        }));
    }
    for handle in handles {
        let _ = handle.join();
    }
    Arc::try_unwrap(pages)
        .map(|pages| pages.into_inner().unwrap_or_default())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Orchestrazione
// ---------------------------------------------------------------------------

/// Genera un nome cartella sicuro e leggibile a partire da un URL.
pub fn folder_name_for_url(url: &Url) -> String {
    let host = url.host_str().unwrap_or("sito");
    let path = url.path().trim_matches('/');
    let mut raw = if path.is_empty() {
        host.to_string()
    } else {
        format!("{host}_{path}")
    };
    if let Some(query) = url.query().filter(|q| !q.is_empty()) {
        raw.push('_');
        raw.push_str(query);
    }
    let decoded = percent_encoding::percent_decode_str(&raw).decode_utf8_lossy();
    let mut sanitized = String::with_capacity(decoded.len().min(100));
    let mut last_underscore = false;
    for c in decoded.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') {
            sanitized.push(c);
            last_underscore = false;
        } else if !last_underscore {
            sanitized.push('_');
            last_underscore = true;
        }
        if sanitized.len() >= 100 {
            break;
        }
    }
    let sanitized = sanitized.trim_matches(['.', '-', '_']).to_string();
    if sanitized.is_empty() {
        format!("link-{:x}", url_hash(url))
    } else {
        sanitized
    }
}

/// Assegna nomi di sottocartella univoci per una lista di URL.
pub fn assign_folder_names(urls: &[Url]) -> Vec<String> {
    let mut taken = HashSet::new();
    urls.iter()
        .map(|url| {
            let base = folder_name_for_url(url);
            if taken.insert(base.clone()) {
                return base;
            }
            for index in 2..10_000 {
                let candidate = format!("{base} ({index})");
                if taken.insert(candidate.clone()) {
                    return candidate;
                }
            }
            format!("link-{:x}", url_hash(url))
        })
        .collect()
}

/// Analizza una pagina (o un intero sito), verifica con richieste parziali
/// le immagini trovate e invia gli eventi alla UI.
#[cfg(test)]
pub fn scan(
    start: &Url,
    options: &ScanOptions,
    cancel: &Arc<AtomicBool>,
    tx: SyncSender<ScanEvent>,
) {
    scan_many(std::slice::from_ref(start), options, cancel, tx);
}

/// Analizza uno o più URL (pagina singola o intero sito per ciascuno),
/// assegnando una sottocartella specifica a ogni link quando ce n'è più d'uno.
pub fn scan_many(
    starts: &[Url],
    options: &ScanOptions,
    cancel: &Arc<AtomicBool>,
    tx: SyncSender<ScanEvent>,
) {
    if starts.is_empty() {
        let _ = tx.send(ScanEvent::Finished);
        return;
    }
    let agent = Arc::new(agent());
    let folders: Vec<Option<String>> = if starts.len() > 1 {
        assign_folder_names(starts).into_iter().map(Some).collect()
    } else {
        vec![None]
    };
    let mut total_candidates = 0usize;

    for (idx, (start, folder)) in starts.iter().zip(folders.iter()).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let prefix = if starts.len() > 1 {
            format!("[{}/{}] ", idx + 1, starts.len())
        } else {
            String::new()
        };
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut seen = Seen::new();

        if options.crawl_site {
            let _ = tx.send(ScanEvent::Status(format!(
                "{prefix}{}",
                i18n::tr().web_robots
            )));
            let (start, robots) = resolve_start(&agent, start);
            let robots = Arc::new(robots);
            let status = i18n::fill(i18n::tr().web_crawling, &[&options.max_pages]);
            let _ = tx.send(ScanEvent::Status(format!("{prefix}{status}")));
            for (page, html) in crawl(&agent, &start, options.max_pages, &robots, cancel) {
                collect_from_html(&html, &page, &mut candidates, &mut seen);
            }
        } else {
            let status = i18n::fill(i18n::tr().web_scanning, &[start]);
            let _ = tx.send(ScanEvent::Status(format!("{prefix}{status}")));
            match fetch_page(&agent, start) {
                Ok((html, page)) => collect_from_html(&html, &page, &mut candidates, &mut seen),
                Err(err) => {
                    let _ = tx.send(ScanEvent::Error(format!("{start}: {err:#}")));
                }
            }
        }

        if cancel.load(Ordering::Relaxed) || candidates.is_empty() {
            continue;
        }
        total_candidates += candidates.len();
        let status = i18n::fill(i18n::tr().web_found, &[&candidates.len()]);
        let _ = tx.send(ScanEvent::Status(format!("{prefix}{status}")));

        let fingerprints = Arc::new(Mutex::new(HashSet::<Fingerprint>::new()));
        let options = options.clone();
        let worker_tx = tx.clone();
        let worker_agent = Arc::clone(&agent);
        let folder = folder.clone();
        pool(candidates, cancel, move |candidate| {
            match guarded(|| {
                probe_candidate(
                    &worker_agent,
                    &candidate,
                    &options,
                    &fingerprints,
                    folder.as_deref(),
                )
            }) {
                Ok(Some(image)) => {
                    let _ = worker_tx.send(ScanEvent::Image(Box::new(image)));
                }
                Ok(None) => {}
                Err(err) => {
                    let _ =
                        worker_tx.send(ScanEvent::Error(format!("{}: {err:#}", candidate.primary)));
                }
            }
        });
    }

    if total_candidates == 0 && !cancel.load(Ordering::Relaxed) {
        let _ = tx.send(ScanEvent::Status(i18n::tr().web_none_found.into()));
    }
    let _ = tx.send(ScanEvent::Finished);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write as _,
        net::{TcpListener, TcpStream},
        sync::mpsc,
    };

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(width, height))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    #[test]
    fn srcset_picks_highest_descriptor() {
        assert_eq!(
            best_srcset("a.jpg 480w, b.jpg 1920w, c.jpg 800w").as_deref(),
            Some("b.jpg")
        );
        assert_eq!(best_srcset("a.jpg 1x, b.jpg 2x").as_deref(), Some("b.jpg"));
        // Nelle liste miste i descriptor "w" battono gli "x".
        assert_eq!(
            best_srcset("a.jpg 2x, b.jpg 800w").as_deref(),
            Some("b.jpg")
        );
        assert_eq!(best_srcset("solo.jpg").as_deref(), Some("solo.jpg"));
        assert_eq!(best_srcset(" , ,"), None);
        // URL CDN con virgole interne (es. Cloudinary).
        assert_eq!(
            best_srcset(
                "https://res.cloudinary.com/demo/w_800,f_auto/foto.jpg 800w, https://res.cloudinary.com/demo/w_1920,f_auto/foto.jpg 1920w"
            )
            .as_deref(),
            Some("https://res.cloudinary.com/demo/w_1920,f_auto/foto.jpg")
        );
    }

    #[test]
    fn extraction_covers_every_source_and_resolves_relative() {
        let html = r#"<html><head>
            <meta property="og:image" content="/social/card.jpg">
            <meta name="twitter:image" content="https://cdn.esempio.it/tw.png">
            <style>.hero { background-image: url('../img/hero.jpg') }</style>
        </head><body>
            <img src="foto-300x200.jpg">
            <img data-src="lazy.webp" data-original="original-full.png">
            <img src="piccola.png" srcset="s.jpg 480w, l.jpg 1920w">
            <img data-srcset="a.jpg 1x, b.jpg 2x">
            <picture><source srcset="x1.avif 800w, x2.jpg 1600w"><img src="default.jpg"></picture>
            <a href="/downloads/bigmap.png">scarica</a>
            <a href="/pagine/altra">link</a>
            <div style="background-image: url('bg-300x200.jpg')">ciao</div>
            <img src="data:image/gif;base64,R0lGOD">
            <img src="blob:https://esempio.it/xyz">
        </body></html>"#;
        let page = url("https://esempio.it/gallery/pagina/");
        let mut candidates = Vec::new();
        let mut seen = Seen::new();
        collect_from_html(html, &page, &mut candidates, &mut seen);

        let primaries: Vec<String> = candidates.iter().map(|c| c.primary.to_string()).collect();
        for expected in [
            "https://esempio.it/social/card.jpg",
            "https://cdn.esempio.it/tw.png",
            "https://esempio.it/gallery/img/hero.jpg",
            "https://esempio.it/gallery/pagina/lazy.webp",
            "https://esempio.it/gallery/pagina/original-full.png",
            "https://esempio.it/gallery/pagina/l.jpg",
            "https://esempio.it/gallery/pagina/b.jpg",
            "https://esempio.it/gallery/pagina/x2.jpg",
            "https://esempio.it/gallery/pagina/default.jpg",
            "https://esempio.it/downloads/bigmap.png",
        ] {
            assert!(
                primaries.contains(&expected.to_string()),
                "manca {expected}"
            );
        }
        assert_eq!(primaries.len(), 13, "primitive: {primaries:?}");
        // data: e blob: non diventano mai candidati.
        assert!(primaries.iter().all(|u| u.starts_with("https://")));
        // Le miniature con suffisso dimensione provano prima l'originale.
        let bg = candidates
            .iter()
            .find(|c| c.primary.path().ends_with("/bg.jpg"))
            .expect("bg.jpg upgradato");
        assert_eq!(
            bg.fallback.as_ref().map(Url::as_str),
            Some("https://esempio.it/gallery/pagina/bg-300x200.jpg")
        );
    }

    #[test]
    fn full_size_collapses_thumbnail_and_original() {
        let html = r#"<img src="a-150x150.jpg"><img src="a.jpg">"#;
        let page = url("https://sito.it/");
        let mut candidates = Vec::new();
        let mut seen = Seen::new();
        collect_from_html(html, &page, &mut candidates, &mut seen);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].primary.path(), "/a.jpg");
        assert!(candidates[0].fallback.is_some());
    }

    #[test]
    fn upgraded_strips_wordpress_shopify_and_cdn_params() {
        // WordPress "-300x200".
        assert_eq!(
            upgraded(&url("https://sito.it/wp-content/uploads/foto-300x200.jpg"))
                .as_ref()
                .map(Url::path),
            Some("/wp-content/uploads/foto.jpg")
        );
        // WordPress "-scaled" e combinazioni.
        assert_eq!(
            upgraded(&url("https://sito.it/foto-scaled.jpg"))
                .as_ref()
                .map(Url::path),
            Some("/foto.jpg")
        );
        assert_eq!(
            upgraded(&url("https://sito.it/foto-1024x768-scaled.jpg"))
                .as_ref()
                .map(Url::path),
            Some("/foto.jpg")
        );
        // Shopify "_1024x1024_crop_center".
        assert_eq!(
            upgraded(&url(
                "https://cdn.shopify.net/s/files/1/0001/prod_1024x1024_crop_center.jpg"
            ))
            .as_ref()
            .map(Url::path),
            Some("/s/files/1/0001/prod.jpg")
        );
        // Parametri CDN di trasformazione.
        let clean = upgraded(&url(
            "https://pics.example.net/800/600.jpg?w=300&h=200&fit=crop&quality=80",
        ));
        assert_eq!(
            clean.as_ref().map(Url::as_str),
            Some("https://pics.example.net/800/600.jpg")
        );
        // I parametri innocui restano.
        let versioned = upgraded(&url("https://sito.it/img.jpg?v=2&w=300"));
        assert_eq!(
            versioned.as_ref().map(Url::as_str),
            Some("https://sito.it/img.jpg?v=2")
        );
        // Gli URL già pieni non cambiano.
        assert_eq!(upgraded(&url("https://sito.it/foto.jpg")), None);
    }

    #[test]
    fn image_header_reads_dimensions_and_rejects_unsupported() {
        let (format, dimensions) = image_header(&png_bytes(320, 200)).unwrap();
        assert_eq!(format, "Png");
        assert_eq!(dimensions, [320, 200]);
        assert_eq!(
            image_header(b"<svg xmlns='http://www.w3.org/2000/svg'></svg>"),
            None
        );
        assert_eq!(
            image_header(b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avif"),
            None
        );
    }

    #[test]
    fn robots_longest_rule_wins_with_wildcards() {
        let text = "User-agent: *\nDisallow: /admin\nAllow: /admin/public\nDisallow: /*.pdf$\nCrawl-delay: 3\n\nUser-agent: AltroBot\nDisallow: /\n";
        let robots = Robots::parse(text, USER_AGENT);
        assert!(robots.allowed(&url("https://sito.it/pagine/ok")));
        assert!(!robots.allowed(&url("https://sito.it/admin/privato")));
        assert!(robots.allowed(&url("https://sito.it/admin/public")));
        assert!(!robots.allowed(&url("https://sito.it/docs/a.pdf")));
        assert!(robots.allowed(&url("https://sito.it/docs/a.pdfx")));
        assert_eq!(robots.crawl_delay, Some(Duration::from_secs(3)));
    }

    #[test]
    fn unique_file_names_number_collisions() {
        let mut taken = HashSet::new();
        assert_eq!(unique_file_name("foto", "jpg", &mut taken), "foto.jpg");
        assert_eq!(unique_file_name("foto", "jpg", &mut taken), "foto (2).jpg");
        assert_eq!(unique_file_name("foto", "jpg", &mut taken), "foto (3).jpg");
    }

    #[test]
    fn file_parts_sanitizes_and_completes_extension() {
        let (stem, extension) = file_parts(&url("https://x.it/p/Caffè premium.png"), "Png", None);
        assert_eq!(extension, "png");
        assert_eq!(stem, "Caff__premium");
        let (stem, extension) = file_parts(&url("https://x.it/render?id=9"), "WebP", None);
        assert_eq!((stem.as_str(), extension.as_str()), ("render", "webp"));
        let (stem, _) = file_parts(&url("https://x.it/"), "Jpeg", Some("image/jpeg"));
        assert!(stem.starts_with("immagine-"), "stem: {stem}");
    }

    #[test]
    fn content_range_total_parses() {
        assert_eq!(content_range_total("bytes 0-262143/1834572"), Some(1834572));
        assert_eq!(content_range_total("bytes 0-9/100"), Some(100));
        assert_eq!(content_range_total("bytes */0"), Some(0));
        assert_eq!(content_range_total("bytes 0-9"), None);
    }

    // -----------------------------------------------------------------------
    // Server HTTP locale: nessuna rete esterna nei test.
    // -----------------------------------------------------------------------

    /// (percorso richiesto, User-Agent, presenza dell'header Range)
    type RequestLog = Arc<Mutex<Vec<(String, String, bool)>>>;

    struct TestServer {
        base: Url,
        addr: std::net::SocketAddr,
        log: RequestLog,
    }

    impl TestServer {
        fn route(&self, path: &str) -> bool {
            self.log
                .lock()
                .unwrap()
                .iter()
                .any(|(served, _, _)| served == path)
        }
    }

    fn status_text(code: u16) -> &'static str {
        match code {
            200 => "200 OK",
            206 => "206 Partial Content",
            302 => "302 Found",
            404 => "404 Not Found",
            _ => "500 Internal Server Error",
        }
    }

    fn spawn_server(routes: Vec<(&str, u16, &str, Vec<u8>)>) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: std::collections::HashMap<String, (u16, String, Vec<u8>)> = routes
            .into_iter()
            .map(|(path, status, content_type, body)| {
                (path.to_string(), (status, content_type.to_string(), body))
            })
            .collect();
        let log: RequestLog = Arc::new(Mutex::new(Vec::new()));
        let server = TestServer {
            base: url(&format!("http://{addr}")),
            addr,
            log: Arc::clone(&log),
        };
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut request = String::new();
                let mut buffer = [0u8; 8192];
                while !request.contains("\r\n\r\n") {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    request.push_str(&String::from_utf8_lossy(&buffer[..read]));
                }
                let mut lines = request.lines();
                let path = lines
                    .next()
                    .unwrap_or_default()
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let mut user_agent = String::new();
                let mut ranged = false;
                for line in request.lines() {
                    if let Some((name, value)) = line.split_once(':') {
                        match name.trim().to_ascii_lowercase().as_str() {
                            "user-agent" => user_agent = value.trim().to_string(),
                            "range" => ranged = true,
                            _ => {}
                        }
                    }
                }
                log.lock().unwrap().push((path.clone(), user_agent, ranged));
                if path == "/shutdown" {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    return;
                }
                let (status, content_type, body) = routes.get(&path).cloned().unwrap_or((
                    404,
                    "text/plain".into(),
                    b"non trovato".to_vec(),
                ));
                // Il server onora Range sui file immagine.
                let (status, extra) =
                    if ranged && status == 200 && content_type.starts_with("image/") {
                        (
                            206u16,
                            format!(
                                "Content-Range: bytes 0-{}/{}\r\n",
                                body.len() - 1,
                                body.len()
                            ),
                        )
                    } else if status == 302 {
                        // Per i redirect il «content type» è la destinazione.
                        (status, format!("Location: {content_type}\r\n"))
                    } else {
                        (status, String::new())
                    };
                let response = format!(
                    "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}Accept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                    status_text(status),
                    content_type,
                    body.len(),
                    extra
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        server
    }

    fn shutdown(server: &TestServer) {
        if let Ok(mut stream) = TcpStream::connect(server.addr) {
            let _ = stream.write_all(b"GET /shutdown HTTP/1.1\r\nHost: test\r\n\r\n");
            let _ = stream.read(&mut [0u8; 128]);
        }
    }

    fn run_scan(start: &Url, options: &ScanOptions) -> (Vec<WebImage>, Vec<String>) {
        let (tx, rx) = mpsc::sync_channel(64);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker = {
            let start = start.clone();
            let options = options.clone();
            std::thread::spawn(move || scan(&start, &options, &cancel, tx))
        };
        let mut images = Vec::new();
        let mut errors = Vec::new();
        for event in rx {
            match event {
                ScanEvent::Image(image) => images.push(*image),
                ScanEvent::Error(error) => errors.push(error),
                ScanEvent::Status(_) => {}
                ScanEvent::Finished => break,
            }
        }
        worker.join().unwrap();
        (images, errors)
    }

    #[test]
    fn probe_uses_range_upgrades_and_fingerprints() {
        let png_a = png_bytes(120, 80);
        let png_b = png_bytes(90, 60);
        let png_c = png_bytes(200, 100);
        let gallery = r#"<img src="/foto-300x200.jpg"><img src="/other/foto-300x200.jpg"><a href="/big.png">g</a><img src="/ripetuta.png">"#;
        let server = spawn_server(vec![
            (
                "/gallery",
                200,
                "text/html; charset=utf-8",
                gallery.as_bytes().to_vec(),
            ),
            // L'originale ricostruito non esiste: si ricade sulla miniatura.
            ("/foto.jpg", 404, "text/plain", b"no".to_vec()),
            ("/foto-300x200.jpg", 200, "image/png", png_a.clone()),
            // Stesso nome file, contenuto diverso: nessuna collisione di impronta.
            ("/other/foto-300x200.jpg", 200, "image/png", png_b.clone()),
            // big.png e ripetuta.png sono la stessa foto: collassano per impronta.
            ("/big.png", 200, "image/png", png_c.clone()),
            ("/ripetuta.png", 200, "image/png", png_c.clone()),
        ]);

        let (images, errors) = run_scan(
            &server.base.join("/gallery").unwrap(),
            &ScanOptions {
                crawl_site: false,
                max_pages: 1,
                min_kb: 0,
                min_width: 0,
                min_height: 0,
            },
        );
        assert!(errors.is_empty(), "errori: {errors:?}");

        // 3 voci su 4 candidate: la duplicata per impronta digitale è caduta.
        assert_eq!(images.len(), 3);
        let urls: Vec<String> = images.iter().map(|image| image.url.to_string()).collect();
        let fallback = images
            .iter()
            .find(|image| image.url.path() == "/foto-300x200.jpg")
            .expect("ricaduta sulla miniatura dopo il 404 dell'originale");
        assert_eq!(
            fallback.alternate.as_ref().map(Url::path),
            Some("/foto.jpg")
        );
        assert_eq!(fallback.dimensions, [120, 80]);
        assert_eq!(fallback.format, "Png");
        assert!(fallback.preview.is_some());
        let other = images
            .iter()
            .find(|image| image.url.path() == "/other/foto-300x200.jpg")
            .expect("seconda foto con stesso nome file");
        assert_eq!(other.dimensions, [90, 60]);
        // Della coppia identica big.png/ripetuta.png ne sopravvive una sola.
        assert_eq!(
            urls.iter().filter(|u| u.ends_with(".png")).count(),
            1,
            "url: {urls:?}"
        );

        // Tutte le richieste usano lo User-Agent di browser, senza suffissi,
        // e le immagini vengono verificate con GET parziale, non con HEAD.
        let log = server.log.lock().unwrap();
        for (path, agent, ranged) in log.iter() {
            assert_eq!(agent, USER_AGENT, "user-agent per {path}: {agent}");
            if path.ends_with(".jpg") || path.ends_with(".png") {
                assert!(ranged, "manca l'header Range per {path}");
            }
        }
        drop(log);
        shutdown(&server);
    }

    #[test]
    fn min_kb_filter_drops_tiny_images() {
        let png = png_bytes(64, 64);
        let server = spawn_server(vec![
            (
                "/gallery",
                200,
                "text/html",
                b"<img src=\"icona.png\">".to_vec(),
            ),
            ("/icona.png", 200, "image/png", png),
        ]);
        let start = server.base.join("/gallery").unwrap();
        let (images, _) = run_scan(
            &start,
            &ScanOptions {
                crawl_site: false,
                max_pages: 1,
                min_kb: 50,
                min_width: 0,
                min_height: 0,
            },
        );
        assert!(images.is_empty());

        // Filtro solo larghezza minima (senza limite di peso).
        let (images, _) = run_scan(
            &start,
            &ScanOptions {
                crawl_site: false,
                max_pages: 1,
                min_kb: 0,
                min_width: 100,
                min_height: 0,
            },
        );
        assert!(images.is_empty());

        // Filtro solo altezza minima (senza limite di peso).
        let (images, _) = run_scan(
            &start,
            &ScanOptions {
                crawl_site: false,
                max_pages: 1,
                min_kb: 0,
                min_width: 0,
                min_height: 100,
            },
        );
        assert!(images.is_empty());

        // Filtro larghezza + altezza soddisfatte (64×64).
        let (images, _) = run_scan(
            &start,
            &ScanOptions {
                crawl_site: false,
                max_pages: 1,
                min_kb: 0,
                min_width: 64,
                min_height: 64,
            },
        );
        assert_eq!(images.len(), 1);
        shutdown(&server);
    }

    #[test]
    fn download_names_and_dedup_files() {
        let png_a = png_bytes(120, 80);
        let png_b = png_bytes(90, 60);
        let server = spawn_server(vec![
            (
                "/gallery",
                200,
                "text/html",
                b"<img src=\"/foto.jpg\"><img src=\"/altro/foto.jpg\">".to_vec(),
            ),
            ("/foto.jpg", 200, "image/png", png_a.clone()),
            ("/altro/foto.jpg", 200, "image/png", png_b.clone()),
        ]);
        let start = server.base.join("/gallery").unwrap();
        let (images, _) = run_scan(
            &start,
            &ScanOptions {
                crawl_site: false,
                max_pages: 1,
                min_kb: 0,
                min_width: 0,
                min_height: 0,
            },
        );
        assert_eq!(images.len(), 2);

        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::sync_channel(64);
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let dir = dir.path().to_path_buf();
            let images = images.clone();
            std::thread::spawn(move || download(images, &dir, &cancel, tx));
        }
        let mut saved = Vec::new();
        for event in rx {
            match event {
                DownloadEvent::Saved(path) => saved.push(path),
                DownloadEvent::Error(error) => panic!("download: {error}"),
                DownloadEvent::Finished { cancelled } => {
                    assert!(!cancelled);
                    break;
                }
            }
        }
        let names: Vec<String> = saved
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        // Stesso nome nell'URL: la seconda diventa "foto (2).jpg".
        assert!(names.contains(&"foto.jpg".to_string()), "nomi: {names:?}");
        assert!(
            names.contains(&"foto (2).jpg".to_string()),
            "nomi: {names:?}"
        );
        // Il contenuto è integro: uno dei due PNG originali per file.
        for path in &saved {
            let content = fs::read(path).unwrap();
            assert!(
                content == png_a || content == png_b,
                "contenuto inatteso in {}",
                path.display()
            );
        }
        shutdown(&server);
    }

    #[test]
    fn crawl_respects_robots_and_page_limit() {
        let png_a = png_bytes(100, 50);
        let png_b = png_bytes(130, 70);
        let page_a = r#"<a href="/b.html">b</a><a href="/private/x.html">p</a><img src="/a.png">"#;
        let page_b = r#"<a href="/c.html">c</a><img src="/b.png">"#;
        let robots = "User-agent: *\nDisallow: /private\n";
        let server = spawn_server(vec![
            ("/robots.txt", 200, "text/plain", robots.as_bytes().to_vec()),
            ("/a.html", 200, "text/html", page_a.as_bytes().to_vec()),
            ("/b.html", 200, "text/html", page_b.as_bytes().to_vec()),
            ("/a.png", 200, "image/png", png_a.clone()),
            ("/b.png", 200, "image/png", png_b.clone()),
        ]);

        let start = server.base.join("/a.html").unwrap();
        let (images, _) = run_scan(
            &start,
            &ScanOptions {
                crawl_site: true,
                max_pages: 10,
                min_kb: 0,
                min_width: 0,
                min_height: 0,
            },
        );
        // Le immagini arrivano da entrambe le pagine visitate.
        let paths: Vec<String> = images
            .iter()
            .map(|image| image.url.path().to_string())
            .collect();
        assert!(paths.contains(&"/a.png".to_string()), "percorsi: {paths:?}");
        assert!(paths.contains(&"/b.png".to_string()), "percorsi: {paths:?}");
        // La pagina vietata da robots.txt non è mai stata richiesta.
        assert!(!server.route("/private/x.html"));
        shutdown(&server);
    }

    #[test]
    fn folder_names_sanitize_and_deduplicate() {
        let urls = vec![
            url("https://esempio.it/galleria/estate-2025/"),
            url("https://esempio.it/"),
            url("https://esempio.it/?page=2"),
        ];
        let names = assign_folder_names(&urls);
        assert_eq!(names[0], "esempio.it_galleria_estate-2025");
        assert_eq!(names[1], "esempio.it");
        assert_eq!(names[2], "esempio.it_page_2");

        // Collisione di nomi sanitizzati: aggiunge " (2)".
        let colliding = vec![
            url("https://esempio.it/a?x=1"),
            url("https://esempio.it/a/x/1"),
        ];
        let dedup = assign_folder_names(&colliding);
        assert_eq!(dedup[0], "esempio.it_a_x_1");
        assert_eq!(dedup[1], "esempio.it_a_x_1 (2)");
    }

    #[test]
    fn scan_many_and_download_creates_folders_only_for_links_with_photos() {
        let png_a = png_bytes(120, 80);
        let png_b = png_bytes(90, 60);
        let server = spawn_server(vec![
            (
                "/album-uno",
                200,
                "text/html",
                b"<img src=\"/uno.png\">".to_vec(),
            ),
            ("/vuoto", 200, "text/html", b"<p>Nessuna foto</p>".to_vec()),
            (
                "/album-due",
                200,
                "text/html",
                b"<img src=\"/due.png\">".to_vec(),
            ),
            ("/uno.png", 200, "image/png", png_a),
            ("/due.png", 200, "image/png", png_b),
        ]);
        let starts = vec![
            server.base.join("/album-uno").unwrap(),
            server.base.join("/vuoto").unwrap(),
            server.base.join("/album-due").unwrap(),
        ];
        let expected_folders = assign_folder_names(&starts);
        let options = ScanOptions {
            crawl_site: false,
            max_pages: 1,
            min_kb: 0,
            min_width: 0,
            min_height: 0,
        };
        let (tx, rx) = mpsc::sync_channel(64);
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let starts = starts.clone();
            let cancel = Arc::clone(&cancel);
            std::thread::spawn(move || scan_many(&starts, &options, &cancel, tx));
        }
        let mut images = Vec::new();
        for event in rx {
            match event {
                ScanEvent::Image(image) => images.push(*image),
                ScanEvent::Finished => break,
                _ => {}
            }
        }
        assert_eq!(images.len(), 2);

        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::sync_channel(64);
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let dir = dir.path().to_path_buf();
            std::thread::spawn(move || download(images, &dir, &cancel, tx));
        }
        let mut saved = Vec::new();
        for event in rx {
            match event {
                DownloadEvent::Saved(path) => saved.push(path),
                DownloadEvent::Error(error) => panic!("download: {error}"),
                DownloadEvent::Finished { cancelled } => {
                    assert!(!cancelled);
                    break;
                }
            }
        }
        assert_eq!(saved.len(), 2);
        assert!(dir
            .path()
            .join(&expected_folders[0])
            .join("uno.png")
            .exists());
        assert!(!dir.path().join(&expected_folders[1]).exists());
        assert!(dir
            .path()
            .join(&expected_folders[2])
            .join("due.png")
            .exists());
        shutdown(&server);
    }

    const NO_LIMITS: ScanOptions = ScanOptions {
        crawl_site: false,
        max_pages: 10,
        min_kb: 0,
        min_width: 0,
        min_height: 0,
    };

    fn candidates_in(html: &str) -> Vec<Candidate> {
        let mut candidates = Vec::new();
        let page = url("https://sito.it/");
        collect_from_html(html, &page, &mut candidates, &mut Seen::new());
        candidates
    }

    #[test]
    fn different_photos_with_a_size_in_the_name_are_all_kept() {
        let found = candidates_in(
            r#"<img src="wall_1920x1080_mare.jpg"><img src="wall_1920x1080_monte.jpg">
               <img src="/img.php?s=1"><img src="/img.php?s=2"><img src="/p.jpg?q=70&w=300">"#,
        );
        assert_eq!(found.len(), 5, "{found:?}");
        assert_eq!(found[4].primary.as_str(), "https://sito.it/p.jpg");
    }

    #[test]
    fn largest_variant_is_the_fallback() {
        let found = candidates_in(
            r#"<img src="a-300x200.jpg"><img src="a-1200x800.jpg"><img src="a-150x150.jpg">"#,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].fallback.as_ref().map(Url::path),
            Some("/a-1200x800.jpg")
        );
    }

    #[test]
    fn html_error_page_with_status_200_falls_back_to_the_thumbnail() {
        let server = spawn_server(vec![
            ("/g", 200, "text/html", b"<img src='/a-90x60.png'>".to_vec()),
            ("/a.png", 200, "text/html", b"<p>non trovato</p>".to_vec()),
            ("/a-90x60.png", 200, "image/png", png_bytes(90, 60)),
        ]);
        let (images, errors) = run_scan(&server.base.join("/g").unwrap(), &NO_LIMITS);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].url.path(), "/a-90x60.png");
        shutdown(&server);
    }

    #[test]
    fn relative_links_follow_redirects_and_base_href() {
        let server = spawn_server(vec![
            ("/start", 302, "/galleria/estate/", Vec::new()),
            (
                "/galleria/estate/",
                200,
                "text/html",
                b"<img src='foto.png'>".to_vec(),
            ),
            (
                "/galleria/estate/foto.png",
                200,
                "image/png",
                png_bytes(9, 9),
            ),
            (
                "/base",
                200,
                "text/html",
                b"<base href='/altrove/'><img src='foto.png'>".to_vec(),
            ),
            ("/altrove/foto.png", 200, "image/png", png_bytes(8, 8)),
        ]);
        for crawl_site in [false, true] {
            let options = ScanOptions {
                crawl_site,
                ..NO_LIMITS
            };
            for (start, expected) in [
                ("/start", "/galleria/estate/foto.png"),
                ("/base", "/altrove/foto.png"),
            ] {
                let (images, errors) = run_scan(&server.base.join(start).unwrap(), &options);
                assert!(errors.is_empty(), "{errors:?}");
                assert_eq!(images.len(), 1, "{start}");
                assert_eq!(images[0].url.path(), expected);
            }
        }
        shutdown(&server);
    }

    #[test]
    fn crawl_moves_to_the_host_the_start_page_redirects_to() {
        let site = spawn_server(vec![
            ("/", 200, "text/html", b"<a href='/due'>x</a>".to_vec()),
            ("/due", 200, "text/html", b"<img src='/x.png'>".to_vec()),
            ("/x.png", 200, "image/png", png_bytes(9, 9)),
        ]);
        let alias = spawn_server(vec![("/", 302, site.base.as_str(), Vec::new())]);
        let options = ScanOptions {
            crawl_site: true,
            ..NO_LIMITS
        };
        let (images, _) = run_scan(&alias.base, &options);
        assert_eq!(images.len(), 1);
        assert!(site.route("/robots.txt"));
        shutdown(&alias);
        shutdown(&site);
    }

    #[test]
    fn huge_robots_patterns_are_handled() {
        let text = format!("User-agent: *\nDisallow: /{}\n", "*a".repeat(400_000));
        let robots = Robots::parse(&text, USER_AGENT);
        assert!(robots.allowed(&url("https://sito.it/aaaa")));
    }

    #[test]
    fn cancelling_does_not_wait_for_the_crawl_delay() {
        let page = br#"<a href="/due">2</a><a href="/tre">3</a>"#.to_vec();
        let server = spawn_server(vec![
            ("/", 200, "text/html", page.clone()),
            ("/due", 200, "text/html", page.clone()),
            ("/tre", 200, "text/html", page),
        ]);
        let robots = Arc::new(Robots::parse("User-agent: *\nCrawl-delay: 60", USER_AGENT));
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            stop.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let pages = crawl(&agent(), &server.base, 10, &robots, &cancel);
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(pages.len(), 1);
        shutdown(&server);
    }

    #[test]
    fn unreachable_original_falls_back_to_the_other_variant() {
        let body = png_bytes(8, 8);
        let server = spawn_server(vec![("/mini.png", 200, "image/png", body.clone())]);
        // Porta appena liberata: la connessione viene rifiutata.
        let closed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let image = WebImage {
            url: url(&format!("http://{closed}/foto.png")),
            alternate: Some(server.base.join("/mini.png").unwrap()),
            page: server.base.clone(),
            bytes: body.len() as u64,
            dimensions: [8, 8],
            format: "Png".into(),
            preview: None,
            folder: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let saved = download_one(&agent(), &image, dir.path()).unwrap();
        assert_eq!(fs::read(saved).unwrap(), body);
        shutdown(&server);
    }
}
