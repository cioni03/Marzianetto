//! Gestione del colore: prima di togliere un profilo ICC i pixel vengono
//! portati in sRGB, lo spazio che tutti presumono in assenza di profilo.
use image::DynamicImage;
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};

pub enum Outcome {
    /// Pixel convertiti in sRGB (o già tali): il profilo non serve più.
    Srgb(DynamicImage),
    /// Il profilo descrive altri pixel (es. CMYK già decodificato in RGB):
    /// non va né applicato né ricopiato.
    Unrelated(DynamicImage),
    /// Profilo illeggibile: pixel invariati.
    Unknown(DynamicImage),
}

/// False solo se il profilo è valido ma descrive un altro tipo di pixel.
pub fn matches_pixels(image: &DynamicImage, icc: &[u8]) -> bool {
    ColorProfile::new_from_slice(icc)
        .map_or(true, |profile| profile.color_space == expected_space(image))
}

fn expected_space(image: &DynamicImage) -> DataColorSpace {
    if image.color().has_color() {
        DataColorSpace::Rgb
    } else {
        DataColorSpace::Gray
    }
}

pub fn to_srgb(image: DynamicImage, icc: &[u8]) -> Outcome {
    let Ok(profile) = ColorProfile::new_from_slice(icc) else {
        return Outcome::Unknown(image);
    };
    if profile.color_space != expected_space(&image) {
        return Outcome::Unrelated(image);
    }
    if image.color().has_color() && is_srgb(&profile) {
        return Outcome::Srgb(image);
    }
    match convert(&image, &profile) {
        Some(converted) => Outcome::Srgb(converted),
        None => Outcome::Unknown(image),
    }
}

/// True se sul reticolo di prova il profilo non cambia i valori (±1): evita
/// arrotondamenti inutili sulle immagini già sRGB.
fn is_srgb(profile: &ColorProfile) -> bool {
    let samples: Vec<u8> = (0..125u32)
        .flat_map(|i| [i % 5, i / 5 % 5, i / 25].map(|level| (level * 63) as u8))
        .collect();
    let mut output = vec![0; samples.len()];
    profile
        .create_transform_8bit(
            Layout::Rgb,
            &ColorProfile::new_srgb(),
            Layout::Rgb,
            TransformOptions::default(),
        )
        .is_ok_and(|transform| transform.transform(&samples, &mut output).is_ok())
        && samples
            .iter()
            .zip(&output)
            .all(|(a, b)| a.abs_diff(*b) <= 1)
}

fn convert(image: &DynamicImage, profile: &ColorProfile) -> Option<DynamicImage> {
    let srgb = ColorProfile::new_srgb();
    let options = TransformOptions::default();
    macro_rules! run {
        ($buffer:expr, $create:ident, $source:expr, $target:expr, $channels:expr) => {{
            let buffer = $buffer;
            let (width, height) = buffer.dimensions();
            let mut output = vec![Default::default(); width as usize * height as usize * $channels];
            profile
                .$create($source, &srgb, $target, options)
                .ok()?
                .transform(buffer.as_raw(), &mut output)
                .ok()?;
            image::ImageBuffer::from_raw(width, height, output)?
        }};
    }
    use DynamicImage as D;
    use Layout::{Gray, GrayAlpha, Rgb, Rgba};
    Some(match image {
        D::ImageRgb8(b) => D::ImageRgb8(run!(b, create_transform_8bit, Rgb, Rgb, 3)),
        D::ImageRgba8(b) => D::ImageRgba8(run!(b, create_transform_8bit, Rgba, Rgba, 4)),
        D::ImageRgb16(b) => D::ImageRgb16(run!(b, create_transform_16bit, Rgb, Rgb, 3)),
        D::ImageRgba16(b) => D::ImageRgba16(run!(b, create_transform_16bit, Rgba, Rgba, 4)),
        // Dal grigio si passa per RGB e si torna a un solo canale.
        D::ImageLuma8(b) => {
            D::ImageLuma8(D::ImageRgb8(run!(b, create_transform_8bit, Gray, Rgb, 3)).to_luma8())
        }
        D::ImageLumaA8(b) => D::ImageLumaA8(
            D::ImageRgba8(run!(b, create_transform_8bit, GrayAlpha, Rgba, 4)).to_luma_alpha8(),
        ),
        D::ImageLuma16(b) => {
            D::ImageLuma16(D::ImageRgb16(run!(b, create_transform_16bit, Gray, Rgb, 3)).to_luma16())
        }
        D::ImageLumaA16(b) => D::ImageLumaA16(
            D::ImageRgba16(run!(b, create_transform_16bit, GrayAlpha, Rgba, 4)).to_luma_alpha16(),
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_p3_is_converted_and_srgb_is_left_alone() {
        let image =
            DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb([200, 60, 60])));
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        let Outcome::Srgb(converted) = to_srgb(image.clone(), &p3) else {
            panic!("P3 non convertito");
        };
        let pixel = *converted.to_rgb8().get_pixel(0, 0);
        // Lo stesso rosso in sRGB richiede valori più saturi.
        assert!(pixel[0] > 210 && pixel[1] < 50, "{pixel:?}");

        let srgb = ColorProfile::new_srgb().encode().unwrap();
        let Outcome::Srgb(same) = to_srgb(image.clone(), &srgb) else {
            panic!("sRGB non riconosciuto");
        };
        assert_eq!(same, image);
        assert!(matches!(to_srgb(image, b"rotto"), Outcome::Unknown(_)));
    }
}
