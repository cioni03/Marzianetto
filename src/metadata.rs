//! La ricodifica parte solo dai pixel. I metadati vengono reinseriti soltanto
//! quando richiesto: nessuna copia opaca del contenitore originale.
use crate::{
    color::{self, Outcome},
    i18n,
};
use anyhow::Result;
use image::{metadata::Orientation, DynamicImage, ImageDecoder, ImageEncoder};
use std::path::Path;

#[derive(Default)]
pub struct Metadata {
    pub exif: Option<Vec<u8>>,
    pub icc: Option<Vec<u8>>,
    pub warnings: Vec<String>,
}

impl Metadata {
    pub fn warn(&mut self, text: &str) {
        self.warnings.push(text.to_owned());
    }
}

/// Decodifica un'immagine. Il profilo ICC è sempre letto, anche quando i
/// metadati vanno rimossi: serve a convertire i colori in sRGB.
pub fn decode(path: &Path, strip: bool) -> Result<(DynamicImage, Metadata)> {
    let (image, _, metadata) = decode_with_format(path, strip)?;
    Ok((image, metadata))
}

pub fn decode_with_format(path: &Path, strip: bool) -> Result<(DynamicImage, String, Metadata)> {
    if crate::heic::is_heic(path) {
        let converted = crate::heic::to_png(path)?;
        let (image, _, metadata) = decode_native(&converted.path().join("image.png"), strip)?;
        return Ok((image, crate::heic::FORMAT.into(), metadata));
    }
    decode_native(path, strip)
}

fn decode_native(path: &Path, strip: bool) -> Result<(DynamicImage, String, Metadata)> {
    let reader = crate::importer::reader(path)?;
    let Some(format) = reader.format() else {
        anyhow::bail!(i18n::tr().err_decode);
    };
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut metadata = Metadata {
        icc: decoder
            .icc_profile()
            .unwrap_or_default()
            .or_else(|| tiff_icc(path, format)),
        ..Default::default()
    };
    if !strip {
        metadata.exif = decoder.exif_metadata()?;
        if decoder.xmp_metadata()?.is_some() {
            metadata.warn(i18n::tr().warn_xmp);
        }
        if let Some(exif) = &mut metadata.exif {
            // Evita che un visualizzatore ruoti nuovamente i pixel già orientati.
            let _ = Orientation::remove_from_exif_chunk(exif);
        }
    }
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok((image, format!("{format:?}"), metadata))
}

/// Nei TIFF piccoli `image` applica ai tag un limite proporzionale ai pixel e
/// ignora in silenzio un profilo più grande: qui si legge direttamente.
fn tiff_icc(path: &Path, format: image::ImageFormat) -> Option<Vec<u8>> {
    if format != image::ImageFormat::Tiff {
        return None;
    }
    let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    tiff::decoder::Decoder::new(file)
        .ok()?
        .get_tag_u8_vec(tiff::tags::Tag::IccProfile)
        .ok()
}

/// Allinea pixel e profilo: se il profilo non verrà salvato nel file di
/// uscita, i colori passano prima in sRGB.
pub fn settle_color(image: DynamicImage, metadata: &mut Metadata, keep_icc: bool) -> DynamicImage {
    let Some(icc) = metadata.icc.take() else {
        return image;
    };
    if keep_icc {
        if color::matches_pixels(&image, &icc) {
            metadata.icc = Some(icc);
        }
        return image;
    }
    match color::to_srgb(image, &icc) {
        Outcome::Srgb(image) | Outcome::Unrelated(image) | Outcome::Unknown(image) => image,
    }
}

pub fn apply_exif(encoder: &mut impl ImageEncoder, metadata: &mut Metadata) {
    if let Some(exif) = &metadata.exif {
        if encoder.set_exif_metadata(exif.clone()).is_err() {
            unsupported_exif(metadata);
        }
    }
}

pub fn unsupported_exif(metadata: &mut Metadata) {
    if metadata.exif.is_some() {
        metadata.warn(i18n::tr().warn_exif);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        compressor,
        model::Source,
        settings::{Destination, OutputFormat, Settings},
    };
    use std::fs;

    fn fixture(dir: &Path) -> Source {
        let path = dir.join("private.jpg");
        // TIFF little-endian: Orientation=6 e ImageDescription privata.
        let description = b"private camera description\0";
        let mut exif = vec![b'I', b'I', 42, 0, 8, 0, 0, 0, 2, 0];
        exif.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]);
        exif.extend_from_slice(&[0x0e, 0x01, 2, 0]);
        exif.extend_from_slice(&(description.len() as u32).to_le_bytes());
        exif.extend_from_slice(&38_u32.to_le_bytes());
        exif.extend_from_slice(&[0; 4]);
        exif.extend_from_slice(description);
        let image = image::RgbImage::from_pixel(12, 8, image::Rgb([50, 100, 150]));
        let mut file = fs::File::create(&path).unwrap();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut file);
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .set_icc_profile(b"private ICC profile".to_vec())
            .unwrap();
        encoder
            .encode(image.as_raw(), 12, 8, image::ExtendedColorType::Rgb8)
            .unwrap();
        drop(file);
        let meta = fs::metadata(&path).unwrap();
        Source {
            path,
            root: dir.to_owned(),
            bytes: meta.len(),
            modified: meta.modified().ok(),
            format: "Jpeg".into(),
            dimensions: [8, 12],
        }
    }

    #[test]
    fn stripping_removes_exif_icc_and_normalizes_orientation() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        let settings = Settings {
            destination: Destination::SameFolder,
            strip_metadata: true,
            ..Default::default()
        };
        let result = compressor::compress(&source, &settings).unwrap();
        let mut decoder = crate::importer::reader(&result.path)
            .unwrap()
            .into_decoder()
            .unwrap();
        assert_eq!(decoder.dimensions(), (8, 12));
        assert!(decoder.exif_metadata().unwrap().is_none());
        assert!(decoder.icc_profile().unwrap().is_none());
        assert!(decoder.xmp_metadata().unwrap().is_none());
        assert!(!fs::read(result.path)
            .unwrap()
            .windows(b"private".len())
            .any(|bytes| bytes == b"private"));
    }

    #[test]
    fn privacy_option_strips_metadata_for_every_output_codec() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        for format in OutputFormat::ALL {
            let settings = Settings {
                destination: Destination::SameFolder,
                convert_format: true,
                format,
                strip_metadata: true,
                ..Default::default()
            };
            let result = compressor::compress(&source, &settings).unwrap();
            assert!(result.warning.is_none());
            assert!(!fs::read(&result.path)
                .unwrap()
                .windows(7)
                .any(|bytes| bytes == b"private"));
            // AVIF è solo in uscita; gli altri codec possono essere riletti.
            if format != OutputFormat::Avif {
                let mut decoder = crate::importer::reader(&result.path)
                    .unwrap()
                    .into_decoder()
                    .unwrap();
                assert!(decoder.exif_metadata().unwrap().is_none());
                assert!(decoder.icc_profile().unwrap().is_none());
                assert!(decoder.xmp_metadata().unwrap().is_none());
                assert_eq!(decoder.dimensions(), (8, 12));
            }
        }
    }

    #[test]
    fn disabled_stripping_preserves_supported_metadata_without_double_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        let settings = Settings {
            destination: Destination::SameFolder,
            strip_metadata: false,
            ..Default::default()
        };
        let result = compressor::compress(&source, &settings).unwrap();
        let mut decoder = crate::importer::reader(&result.path)
            .unwrap()
            .into_decoder()
            .unwrap();
        assert_eq!(decoder.dimensions(), (8, 12));
        assert_eq!(decoder.orientation().unwrap(), Orientation::NoTransforms);
        assert!(decoder.exif_metadata().unwrap().is_some());
        assert_eq!(
            decoder.icc_profile().unwrap().unwrap(),
            b"private ICC profile"
        );
        assert!(result.warning.is_none());
    }

    #[test]
    fn unsupported_metadata_produces_warning_not_false_original_retention() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path());
        let settings = Settings {
            destination: Destination::SameFolder,
            convert_format: true,
            format: OutputFormat::WebP,
            strip_metadata: false,
            ..Default::default()
        };
        let result = compressor::compress(&source, &settings).unwrap();
        assert!(result.warning.unwrap().contains("EXIF"));
        assert!(!result.original_retained);
    }
}
