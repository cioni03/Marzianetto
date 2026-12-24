//! Riduzione a tavolozza per i PNG: taglio mediano sull'istogramma, qualche
//! passo di k-means e diffusione dell'errore. Se 256 colori non bastano per la
//! qualità richiesta il risultato è None e il PNG resta senza perdita.
use image::RgbaImage;
use std::collections::HashMap;

pub struct Indexed {
    pub palette: Vec<[u8; 4]>,
    pub indices: Vec<u8>,
}

/// Pixel simili (5 bit per canale) accorpati conservando media e varianza.
#[derive(Clone, Default)]
struct Bucket {
    sum: [u64; 4],
    squares: u64,
    count: u64,
    mean: [f32; 4],
}

/// Errore quadratico medio tollerato per pixel, somma dei quattro canali in
/// scala 0–255. La curva ricalca quella di pngquant: circa 36 a qualità 80.
fn tolerance(quality: u8) -> f64 {
    let quality = f64::from(quality);
    let extra = (0.016 / (0.001 + quality) - 0.001).max(0.0);
    (extra + 2.5 / (210.0 + quality).powf(1.2) * (100.1 - quality) / 100.0) * 65_025.0
}

fn distance(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let mut total = 0.0;
    for channel in 0..4 {
        let delta = a[channel] - b[channel];
        total += delta * delta;
    }
    total
}

fn nearest(palette: &[[f32; 4]], color: &[f32; 4]) -> (usize, f32) {
    let mut best = (0, f32::MAX);
    for (index, entry) in palette.iter().enumerate() {
        let error = distance(entry, color);
        if error < best.1 {
            best = (index, error);
        }
    }
    best
}

fn histogram(image: &RgbaImage) -> Vec<Bucket> {
    let mut buckets: HashMap<u32, Bucket> = HashMap::new();
    for pixel in image.pixels() {
        // I pixel invisibili hanno una voce dedicata nella tavolozza.
        if pixel[3] == 0 {
            continue;
        }
        let key = pixel
            .0
            .iter()
            .fold(0u32, |key, &value| key << 5 | u32::from(value >> 3));
        let bucket = buckets.entry(key).or_default();
        for channel in 0..4 {
            let value = u64::from(pixel[channel]);
            bucket.sum[channel] += value;
            bucket.squares += value * value;
        }
        bucket.count += 1;
    }
    // Ordine stabile: HashMap itera in ordine casuale, il file deve essere
    // identico a parità di immagine.
    let mut buckets: Vec<_> = buckets.into_iter().collect();
    buckets.sort_unstable_by_key(|(key, _)| *key);
    buckets
        .into_iter()
        .map(|(_, mut bucket)| {
            bucket.mean = bucket.sum.map(|sum| sum as f32 / bucket.count as f32);
            bucket
        })
        .collect()
}

/// Canale con la varianza maggiore e varianza totale (pesata) di un gruppo.
fn spread(group: &[Bucket]) -> (usize, f64) {
    let count: f64 = group.iter().map(|bucket| bucket.count as f64).sum();
    let mut widest = (0, 0.0);
    for channel in 0..4 {
        let mean = group
            .iter()
            .map(|bucket| bucket.sum[channel] as f64)
            .sum::<f64>()
            / count;
        let variance: f64 = group
            .iter()
            .map(|bucket| (f64::from(bucket.mean[channel]) - mean).powi(2) * bucket.count as f64)
            .sum();
        if variance > widest.1 {
            widest = (channel, variance);
        }
    }
    widest
}

fn average(group: &[Bucket]) -> [f32; 4] {
    let count: u64 = group.iter().map(|bucket| bucket.count).sum();
    std::array::from_fn(|channel| {
        let sum: u64 = group.iter().map(|bucket| bucket.sum[channel]).sum();
        sum as f32 / count.max(1) as f32
    })
}

fn median_cut(buckets: &mut [Bucket], colors: usize) -> Vec<[f32; 4]> {
    let mut groups = vec![(spread(buckets), buckets)];
    while groups.len() < colors {
        let Some(widest) = (0..groups.len())
            .filter(|&index| groups[index].1.len() > 1)
            .max_by(|&a, &b| groups[a].0 .1.total_cmp(&groups[b].0 .1))
        else {
            break;
        };
        let ((channel, _), group) = groups.swap_remove(widest);
        group.sort_by(|a, b| a.mean[channel].total_cmp(&b.mean[channel]));
        let mean = average(group)[channel];
        let split = group
            .partition_point(|bucket| bucket.mean[channel] < mean)
            .clamp(1, group.len() - 1);
        let (low, high) = group.split_at_mut(split);
        groups.push((spread(low), low));
        groups.push((spread(high), high));
    }
    groups.iter().map(|(_, group)| average(group)).collect()
}

/// Sposta ogni colore al centro dei pixel che rappresenta.
fn refine(palette: &mut [[f32; 4]], buckets: &[Bucket]) {
    let mut sums = vec![([0.0f64; 4], 0.0f64); palette.len()];
    for bucket in buckets {
        let (sum, count) = &mut sums[nearest(palette, &bucket.mean).0];
        for (total, value) in sum.iter_mut().zip(bucket.sum) {
            *total += value as f64;
        }
        *count += bucket.count as f64;
    }
    for (entry, (sum, count)) in palette.iter_mut().zip(sums) {
        if count > 0.0 {
            *entry = sum.map(|total| (total / count) as f32);
        }
    }
}

fn mean_error(palette: &[[f32; 4]], buckets: &[Bucket], pixels: f64) -> f64 {
    let mut total = 0.0;
    for bucket in buckets {
        let count = bucket.count as f64;
        let within = bucket.squares as f64
            - bucket
                .sum
                .iter()
                .map(|&sum| (sum as f64).powi(2) / count)
                .sum::<f64>();
        total += within + f64::from(nearest(palette, &bucket.mean).1) * count;
    }
    total / pixels
}

pub fn quantize(image: &RgbaImage, quality: u8) -> Option<Indexed> {
    if quality >= 100 || image.is_empty() {
        return None;
    }
    let transparent = image.pixels().any(|pixel| pixel[3] == 0);
    let mut buckets = histogram(image);
    if buckets.is_empty() {
        return None;
    }
    let colors = match quality {
        0..=24 => 64,
        25..=49 => 128,
        _ => 256,
    } - usize::from(transparent);
    let mut palette = median_cut(&mut buckets, colors);
    for _ in 0..4 {
        refine(&mut palette, &buckets);
    }
    // I colori finali sono interi: arrotonda prima di misurare l'errore.
    for entry in &mut palette {
        *entry = entry.map(f32::round);
    }
    // I pixel invisibili non hanno errore: contarli nasconderebbe quello di un
    // piccolo soggetto su un grande sfondo trasparente.
    let pixels = buckets.iter().map(|bucket| bucket.count).sum::<u64>() as f64;
    if mean_error(&palette, &buckets, pixels) > tolerance(quality) {
        return None;
    }
    let indices = dither(image, &palette);
    let mut palette: Vec<[u8; 4]> = palette
        .iter()
        .map(|entry| entry.map(|value| value as u8))
        .collect();
    if transparent {
        palette.push([0; 4]);
    }
    Some(Indexed { palette, indices })
}

/// Floyd–Steinberg attenuato: evita le bande nelle sfumature senza sporcare le
/// tinte piatte. L'errore non attraversa i pixel del tutto trasparenti.
fn dither(image: &RgbaImage, palette: &[[f32; 4]]) -> Vec<u8> {
    const STRENGTH: f32 = 0.8;
    const CACHE_LIMIT: usize = 1 << 20;
    let width = image.width() as usize;
    let invisible = palette.len() as u8;
    let mut cache: HashMap<[u8; 4], u8> = HashMap::new();
    let mut current = vec![[0.0f32; 3]; width + 2];
    let mut next = current.clone();
    let mut indices = Vec::with_capacity(width * image.height() as usize);
    for row in image.rows() {
        for (x, pixel) in row.enumerate() {
            if pixel[3] == 0 {
                indices.push(invisible);
                continue;
            }
            let mut wanted = pixel.0;
            for channel in 0..3 {
                wanted[channel] =
                    (f32::from(pixel[channel]) + current[x + 1][channel]).round() as u8;
            }
            if cache.len() > CACHE_LIMIT {
                cache.clear();
            }
            let index = *cache
                .entry(wanted)
                .or_insert_with(|| nearest(palette, &wanted.map(f32::from)).0 as u8);
            indices.push(index);
            for channel in 0..3 {
                let error = (f32::from(wanted[channel]) - palette[usize::from(index)][channel])
                    * STRENGTH
                    / 16.0;
                current[x + 2][channel] += error * 7.0;
                next[x][channel] += error * 3.0;
                next[x + 1][channel] += error * 5.0;
                next[x + 2][channel] += error;
            }
        }
        std::mem::swap(&mut current, &mut next);
        next.fill([0.0; 3]);
    }
    indices
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient() -> RgbaImage {
        RgbaImage::from_fn(256, 128, |x, y| {
            image::Rgba([x as u8, (y * 2) as u8, ((x + y) / 2) as u8, 255])
        })
    }

    #[test]
    fn respects_quality_and_stays_close_to_the_original() {
        let image = gradient();
        assert!(quantize(&image, 100).is_none());
        assert!(quantize(&image, 99).is_none());
        let indexed = quantize(&image, 60).unwrap();
        assert!(indexed.palette.len() <= 256);
        assert_eq!(indexed.indices.len(), 256 * 128);
        let error: f64 = image
            .pixels()
            .zip(&indexed.indices)
            .map(|(pixel, &index)| {
                let color = indexed.palette[usize::from(index)];
                (0..4)
                    .map(|c| (f64::from(pixel[c]) - f64::from(color[c])).powi(2))
                    .sum::<f64>()
            })
            .sum::<f64>()
            / indexed.indices.len() as f64;
        assert!(error < 250.0, "errore {error}");
    }

    #[test]
    fn transparent_pixels_stay_transparent_and_output_is_repeatable() {
        let mut image = gradient();
        for x in 0..40 {
            image.put_pixel(x, 5, image::Rgba([9, 9, 9, 0]));
        }
        let first = quantize(&image, 40).unwrap();
        let second = quantize(&image, 40).unwrap();
        assert_eq!(first.indices, second.indices);
        for (pixel, &index) in image.pixels().zip(&first.indices) {
            assert_eq!(first.palette[usize::from(index)][3], pixel[3]);
        }
    }

    #[test]
    fn a_large_transparent_background_does_not_lower_the_quality() {
        // Troppi colori per la tavolozza a qualità 95, con o senza sfondo.
        let detail = RgbaImage::from_fn(64, 64, |x, y| {
            image::Rgba([(x * 4) as u8, (y * 4) as u8, ((x ^ y) * 4) as u8, 255])
        });
        assert!(quantize(&detail, 95).is_none());
        let mut framed = RgbaImage::new(640, 640);
        image::imageops::replace(&mut framed, &detail, 200, 200);
        assert!(quantize(&framed, 95).is_none());
    }
}
