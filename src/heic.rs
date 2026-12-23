//! Lettura delle foto HEIC/HEIF. Il formato è coperto da brevetti e non esiste
//! un decoder con licenza compatibile da includere: su macOS si usa `sips`, il
//! convertitore di sistema; altrove il formato non è supportato.
use anyhow::{bail, Result};
use std::{io::Read, path::Path};
use tempfile::TempDir;

/// Nome interno del formato, come quelli prodotti dal crate `image`.
pub const FORMAT: &str = "Heic";

/// Riconosce il contenuto, non l'estensione: molte foto cambiano nome.
pub fn is_heic(path: &Path) -> bool {
    let mut header = [0; 12];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok()
        && &header[4..8] == b"ftyp"
        && matches!(
            &header[8..12],
            b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1"
        )
}

/// Converte in un PNG temporaneo («image.png» nella cartella restituita).
pub fn to_png(path: &Path) -> Result<TempDir> {
    let error = crate::i18n::tr().err_heic_decode;
    if !cfg!(target_os = "macos") {
        bail!(error);
    }
    let folder = tempfile::tempdir()?;
    // Percorso assoluto: un nome che inizia con «-» non diventa un'opzione.
    let output = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "png"])
        .arg(path.canonicalize()?)
        .arg("--out")
        .arg(folder.path().join("image.png"))
        .output()?;
    if !output.status.success() || !folder.path().join("image.png").is_file() {
        bail!("{error} {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(folder)
}
