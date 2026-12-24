//! Rimozione dei metadati senza ricodificare i pixel: serve quando il file
//! originale viene copiato o mantenuto così com'è. Restano solo le parti
//! necessarie a mostrare l'immagine (profilo colore, animazione e, se serve,
//! un EXIF minimo con il solo orientamento).
use image::metadata::Orientation;

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Restituisce il file ripulito, oppure None se il formato non è gestito o la
/// struttura non è riconoscibile: in quel caso chi chiama deve avvisare.
pub fn strip(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.starts_with(&[0xff, 0xd8]) {
        jpeg(bytes)
    } else if bytes.starts_with(PNG_SIGNATURE) {
        png(bytes)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        webp(bytes)
    } else if bytes.starts_with(b"GIF8") {
        gif(bytes)
    } else if bytes.starts_with(b"BM") {
        // BMP non ha contenitori di metadati.
        Some(bytes.to_vec())
    } else {
        None
    }
}

/// EXIF minimo (TIFF little-endian) con il solo tag Orientation, se non banale.
fn orientation_only(exif: &[u8]) -> Option<Vec<u8>> {
    let orientation = Orientation::from_exif_chunk(exif)?;
    if orientation == Orientation::NoTransforms {
        return None;
    }
    let mut chunk = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    chunk.extend_from_slice(&[orientation.to_exif(), 0, 0, 0, 0, 0, 0, 0]);
    Some(chunk)
}

fn jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    const EXIF: &[u8] = b"Exif\0\0";
    let mut body = Vec::with_capacity(bytes.len());
    let mut orientation = None;
    let mut position = 2;
    loop {
        if *bytes.get(position)? != 0xff {
            return None;
        }
        // Prima di un marker sono ammessi byte 0xFF di riempimento.
        while *bytes.get(position + 1)? == 0xff {
            position += 1;
        }
        let marker = bytes[position + 1];
        if marker == 0xd9 {
            // Tutto ciò che segue EOI (anteprime MPF, video) viene scartato.
            body.extend_from_slice(&[0xff, 0xd9]);
            break;
        }
        let length = u16::from_be_bytes([*bytes.get(position + 2)?, *bytes.get(position + 3)?]);
        let end = position + 2 + usize::from(length).max(2);
        let segment = bytes.get(position..end)?;
        let payload = &segment[4..];
        let keep = match marker {
            0xe0 => payload.starts_with(b"JFIF"),
            0xe1 => {
                if let Some(exif) = payload.strip_prefix(EXIF) {
                    orientation = orientation.or_else(|| orientation_only(exif));
                }
                false
            }
            0xe2 => payload.starts_with(b"ICC_PROFILE\0"),
            // Adobe: indica la trasformazione colore, serve per decodificare.
            0xee => payload.starts_with(b"Adobe"),
            0xe3..=0xef | 0xfe => false,
            _ => true,
        };
        if keep {
            body.extend_from_slice(segment);
        }
        position = end;
        if marker == 0xda {
            // Dati compressi: finiscono al primo marker diverso da RSTn.
            let start = position;
            while !(*bytes.get(position)? == 0xff
                && !matches!(*bytes.get(position + 1)?, 0 | 0xd0..=0xd7 | 0xff))
            {
                position += 1;
            }
            body.extend_from_slice(&bytes[start..position]);
        }
    }
    let mut output = vec![0xff, 0xd8];
    let mut rest = body.as_slice();
    // JFIF, se presente, deve restare il primo segmento.
    if rest.starts_with(&[0xff, 0xe0]) {
        let length = 2 + usize::from(u16::from_be_bytes([rest[2], rest[3]]));
        output.extend_from_slice(&rest[..length]);
        rest = &rest[length..];
    }
    if let Some(exif) = orientation {
        output.extend_from_slice(&[0xff, 0xe1]);
        output.extend_from_slice(&((2 + EXIF.len() + exif.len()) as u16).to_be_bytes());
        output.extend_from_slice(EXIF);
        output.extend_from_slice(&exif);
    }
    output.extend_from_slice(rest);
    Some(output)
}

fn png(bytes: &[u8]) -> Option<Vec<u8>> {
    const KEEP: [&[u8; 4]; 13] = [
        b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"cICP", b"mDCV", b"cLLI", b"sBIT", b"pHYs",
        b"acTL", b"fcTL", b"fdAT",
    ];
    let mut output = PNG_SIGNATURE.to_vec();
    let mut position = PNG_SIGNATURE.len();
    loop {
        let length = u32::from_be_bytes(bytes.get(position..position + 4)?.try_into().ok()?);
        let end = position.checked_add(12)?.checked_add(length as usize)?;
        let chunk = bytes.get(position..end)?;
        let kind: &[u8; 4] = chunk[4..8].try_into().ok()?;
        if kind == b"eXIf" {
            let (body, crc) = chunk.split_at(chunk.len() - 4);
            // Con un codice di controllo errato i decoder ignorano il blocco:
            // riscriverlo valido farebbe ruotare un'immagine che era dritta.
            let valid = crc32(&body[4..]).to_be_bytes() == crc;
            if let Some(exif) = orientation_only(&body[8..]).filter(|_| valid) {
                let start = output.len() + 4;
                output.extend_from_slice(&(exif.len() as u32).to_be_bytes());
                output.extend_from_slice(b"eXIf");
                output.extend_from_slice(&exif);
                let crc = crc32(&output[start..]);
                output.extend_from_slice(&crc.to_be_bytes());
            }
        } else if kind[0].is_ascii_uppercase() || KEEP.contains(&kind) {
            output.extend_from_slice(chunk);
        }
        if kind == b"IEND" {
            return Some(output);
        }
        position = end;
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |mut crc, &byte| {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
        crc
    })
}

fn webp(bytes: &[u8]) -> Option<Vec<u8>> {
    const EXIF_FLAG: u8 = 0x08;
    const XMP_FLAG: u8 = 0x04;
    let mut output = bytes.get(..12)?.to_vec();
    let mut flags_at = None;
    let mut orientation = None;
    let mut position = 12;
    let total = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize + 8;
    let total = total.min(bytes.len());
    while position + 8 <= total {
        let length = u32::from_le_bytes(bytes[position + 4..position + 8].try_into().ok()?);
        let data_end = (position + 8).checked_add(length as usize)?;
        let data = bytes.get(position + 8..data_end)?;
        let kind = &bytes[position..position + 4];
        match kind {
            b"EXIF" => {
                // Alcuni programmi antepongono il prefisso usato nei JPEG.
                orientation = orientation_only(data.strip_prefix(b"Exif\0\0").unwrap_or(data));
            }
            b"VP8X" | b"VP8 " | b"VP8L" | b"ALPH" | b"ICCP" | b"ANIM" | b"ANMF" => {
                if kind == b"VP8X" {
                    flags_at = Some(output.len() + 8);
                }
                push_riff(&mut output, kind, data);
            }
            _ => {}
        }
        position = data_end + (length as usize & 1);
    }
    if let Some(at) = flags_at {
        *output.get_mut(at)? &= !(EXIF_FLAG | XMP_FLAG);
        if let Some(exif) = orientation {
            output[at] |= EXIF_FLAG;
            push_riff(&mut output, b"EXIF", &exif);
        }
    }
    let size = (output.len() - 8) as u32;
    output[4..8].copy_from_slice(&size.to_le_bytes());
    Some(output)
}

fn push_riff(output: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
    output.extend_from_slice(kind);
    output.extend_from_slice(&(data.len() as u32).to_le_bytes());
    output.extend_from_slice(data);
    if data.len() % 2 == 1 {
        output.push(0);
    }
}

fn gif(bytes: &[u8]) -> Option<Vec<u8>> {
    let table = |flags: u8| {
        if flags & 0x80 != 0 {
            3 << ((flags & 7) + 1)
        } else {
            0
        }
    };
    // Fine di una catena di sotto-blocchi, terminatore incluso.
    let blocks_end = |mut at: usize| -> Option<usize> {
        loop {
            let length = usize::from(*bytes.get(at)?);
            at += 1 + length;
            if length == 0 {
                return Some(at);
            }
        }
    };
    let mut position = 13 + table(*bytes.get(10)?);
    let mut output = bytes.get(..position)?.to_vec();
    loop {
        let start = position;
        let keep = match *bytes.get(position)? {
            0x3b => {
                output.push(0x3b);
                return Some(output);
            }
            0x21 => {
                let label = *bytes.get(position + 1)?;
                position = blocks_end(position + 2)?;
                match label {
                    0xfe => false,
                    // Conserva solo il numero di ripetizioni e il profilo colore.
                    0xff => matches!(
                        bytes.get(start + 3..start + 14),
                        Some(b"NETSCAPE2.0" | b"ANIMEXTS1.0" | b"ICCRGBG1012")
                    ),
                    _ => true,
                }
            }
            0x2c => {
                let flags = *bytes.get(position + 9)?;
                position = blocks_end(position + 10 + table(flags) + 1)?;
                true
            }
            _ => return None,
        };
        if keep {
            output.extend_from_slice(bytes.get(start..position)?);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageDecoder, ImageEncoder, ImageFormat, ImageReader};
    use std::io::Cursor;

    fn private_exif() -> Vec<u8> {
        // Orientation=6 più una descrizione privata.
        let text = b"SECRET-GPS\0\0";
        let mut exif = b"II*\0\x08\0\0\0\x02\0".to_vec();
        exif.extend_from_slice(&[0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]);
        exif.extend_from_slice(&[0x0e, 1, 2, 0, text.len() as u8, 0, 0, 0, 38, 0, 0, 0]);
        exif.extend_from_slice(&[0; 4]);
        exif.extend_from_slice(text);
        exif
    }

    fn contains(bytes: &[u8], needle: &[u8]) -> bool {
        bytes.windows(needle.len()).any(|window| window == needle)
    }

    fn check(original: &[u8], clean: &[u8], format: ImageFormat) {
        assert!(contains(original, b"SECRET"));
        assert!(!contains(clean, b"SECRET"), "{format:?}");
        let open = |bytes: &[u8]| {
            ImageReader::with_format(Cursor::new(bytes.to_vec()), format)
                .into_decoder()
                .unwrap()
                .orientation()
                .unwrap()
        };
        assert_eq!(open(original), Orientation::Rotate90);
        assert_eq!(open(clean), Orientation::Rotate90, "{format:?}");
        assert_eq!(
            image::load_from_memory(original).unwrap().to_rgba8(),
            image::load_from_memory(clean).unwrap().to_rgba8()
        );
        // Un secondo passaggio non trova altro da togliere.
        assert_eq!(strip(clean).unwrap(), clean);
    }

    #[test]
    fn jpeg_keeps_pixels_and_orientation_only() {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut bytes);
        encoder.set_exif_metadata(private_exif()).unwrap();
        let pixels: Vec<u8> = (0..40 * 30 * 3).map(|i| (i % 251) as u8).collect();
        encoder
            .encode(&pixels, 40, 30, image::ExtendedColorType::Rgb8)
            .unwrap();
        // Dati aggiunti in coda, come nelle foto con video incorporato.
        bytes.extend_from_slice(b"SECRET trailing video");
        check(&bytes, &strip(&bytes).unwrap(), ImageFormat::Jpeg);
    }

    #[test]
    fn png_keeps_pixels_and_orientation_only() {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
        encoder.set_exif_metadata(private_exif()).unwrap();
        encoder
            .write_image(&[90; 12 * 8 * 3], 12, 8, image::ExtendedColorType::Rgb8)
            .unwrap();
        check(&bytes, &strip(&bytes).unwrap(), ImageFormat::Png);
    }

    #[test]
    fn webp_keeps_pixels_and_orientation_only() {
        let simple = webp::Encoder::from_rgb(&[90; 12 * 8 * 3], 12, 8).encode_lossless();
        let mut bytes = b"RIFF\0\0\0\0WEBP".to_vec();
        push_riff(&mut bytes, b"VP8X", &[0x0c, 0, 0, 0, 11, 0, 0, 7, 0, 0]);
        bytes.extend_from_slice(&simple[12..]);
        push_riff(&mut bytes, b"EXIF", &private_exif());
        push_riff(&mut bytes, b"XMP ", b"<x>SECRET</x>");
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        check(&bytes, &strip(&bytes).unwrap(), ImageFormat::WebP);
    }

    #[test]
    fn gif_loses_comments_but_keeps_frames() {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            encoder
                .set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for level in [10, 200] {
                let frame = image::RgbaImage::from_pixel(8, 8, image::Rgba([level, 0, 0, 255]));
                encoder.encode_frame(image::Frame::new(frame)).unwrap();
            }
        }
        assert_eq!(strip(&bytes).unwrap(), bytes);
        let trailer = bytes.pop().unwrap();
        bytes.extend_from_slice(b"\x21\xfe\x06SECRET\0");
        bytes.push(trailer);
        let clean = strip(&bytes).unwrap();
        assert!(!contains(&clean, b"SECRET"));
        assert!(contains(&clean, b"NETSCAPE2.0"));
        assert_eq!(clean.len(), bytes.len() - 10);
    }

    #[test]
    fn truncated_files_are_refused_not_mangled() {
        for bytes in [
            &b"\xff\xd8\xff\xe1\xff"[..],
            PNG_SIGNATURE,
            b"GIF89a",
            b"II*\0",
        ] {
            assert!(strip(bytes).is_none());
        }
    }

    #[test]
    fn png_orientation_with_a_wrong_checksum_stays_ignored() {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
        encoder.set_exif_metadata(private_exif()).unwrap();
        encoder
            .write_image(&[90; 12 * 8 * 3], 12, 8, image::ExtendedColorType::Rgb8)
            .unwrap();
        let at = bytes.windows(4).position(|w| w == b"eXIf").unwrap();
        bytes[at + 4 + private_exif().len()] ^= 0xff;
        let orientation = |bytes: &[u8]| {
            ImageReader::with_format(Cursor::new(bytes.to_vec()), ImageFormat::Png)
                .into_decoder()
                .unwrap()
                .orientation()
                .unwrap()
        };
        assert_eq!(orientation(&bytes), Orientation::NoTransforms);
        let clean = strip(&bytes).unwrap();
        assert_eq!(orientation(&clean), Orientation::NoTransforms);
        assert!(!contains(&clean, b"SECRET"));
    }
}
