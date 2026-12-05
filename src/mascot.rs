use crate::theme;
use eframe::egui::{self, Color32, TextureHandle, Vec2};
use image::{codecs::gif::GifDecoder, AnimationDecoder, RgbaImage};
use std::{
    collections::VecDeque,
    io::Cursor,
    time::{Duration, Instant},
};

/// Sfondo esatto delle due GIF (#0D142F), allineato a `theme::PANEL` e `theme::BACKGROUND`.
pub const MASCOT_BG: Color32 = theme::PANEL;

const WORKING_GIF: &[u8] = include_bytes!("../packaging/assets/marzianetto_1.gif");
const COMPLETED_GIF: &[u8] = include_bytes!("../packaging/assets/marzianetto_2.gif");
const IDLE_GIF: &[u8] = include_bytes!("../packaging/assets/marzianetto_3.gif");

/// Moltiplicatori di velocità: rendono lo sparo, il rimpicciolimento e l'idle scattanti e leggibili.
const WORKING_SPEED: f64 = 2.4;
const COMPLETED_SPEED: f64 = 2.8;
const IDLE_SPEED: f64 = 1.8;
const IDLE_PAUSE: Duration = Duration::from_secs(4);

struct GifFrame {
    texture: TextureHandle,
    duration: Duration,
}

struct GifClip {
    frames: Vec<GifFrame>,
}

impl GifClip {
    fn decode(ctx: &egui::Context, name: &str, bytes: &[u8], speed: f64) -> Self {
        let decoder = GifDecoder::new(Cursor::new(bytes))
            .expect("embedded mascot GIF must have a valid header");
        let frames = decoder
            .into_frames()
            .enumerate()
            .map(|(idx, frame)| {
                let frame = frame.expect("embedded mascot GIF frame must decode");
                let (numer, denom) = frame.delay().numer_denom_ms();
                let raw_ms = numer as f64 / denom.max(1) as f64;
                let ms = (raw_ms / speed).round().max(24.0) as u64;
                let mut rgba = frame.into_buffer();
                clear_border_background(&mut rgba);
                let size = [rgba.width() as usize, rgba.height() as usize];
                let image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                let texture = ctx.load_texture(
                    format!("{name}-frame-{idx}"),
                    image,
                    egui::TextureOptions::LINEAR,
                );
                GifFrame {
                    texture,
                    duration: Duration::from_millis(ms),
                }
            })
            .collect();
        Self { frames }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MascotPhase {
    Idle,
    WorkingLoop,
    CompletedOnce { queued: bool },
}

pub struct MascotPlayer {
    working: Option<GifClip>,
    completed: Option<GifClip>,
    phase: MascotPhase,
    frame_index: usize,
    frame_started: Instant,
    is_working: bool,
}

impl Default for MascotPlayer {
    fn default() -> Self {
        Self {
            working: None,
            completed: None,
            phase: MascotPhase::Idle,
            frame_index: 0,
            frame_started: Instant::now(),
            is_working: false,
        }
    }
}

impl MascotPlayer {
    pub fn start(&mut self) {
        self.is_working = true;
        self.phase = MascotPhase::WorkingLoop;
        self.frame_index = 0;
        self.frame_started = Instant::now();
    }

    pub fn on_photo_completed(&mut self) {
        match &mut self.phase {
            MascotPhase::Idle | MascotPhase::WorkingLoop => {
                self.phase = MascotPhase::CompletedOnce { queued: false };
                self.frame_index = 0;
                self.frame_started = Instant::now();
            }
            MascotPhase::CompletedOnce { queued } => {
                *queued = true;
            }
        }
    }

    pub fn finish(&mut self) {
        self.is_working = false;
        match &mut self.phase {
            MascotPhase::WorkingLoop => {
                self.phase = MascotPhase::Idle;
                self.frame_index = 0;
            }
            MascotPhase::CompletedOnce { queued } => {
                // Lascia completare l'ultima animazione di fine foto senza accodarne altre.
                *queued = false;
            }
            MascotPhase::Idle => {}
        }
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.phase, MascotPhase::Idle)
    }

    pub fn is_shrinking(&self) -> bool {
        matches!(self.phase, MascotPhase::CompletedOnce { .. })
    }

    fn ensure_loaded(&mut self, ctx: &egui::Context) {
        if self.working.is_none() {
            self.working = Some(GifClip::decode(
                ctx,
                "mascot-working",
                WORKING_GIF,
                WORKING_SPEED,
            ));
        }
        if self.completed.is_none() {
            self.completed = Some(GifClip::decode(
                ctx,
                "mascot-completed",
                COMPLETED_GIF,
                COMPLETED_SPEED,
            ));
        }
    }

    pub fn update(&mut self, ctx: &egui::Context) {
        if !self.is_active() {
            return;
        }
        self.ensure_loaded(ctx);

        loop {
            let clip = match self.phase {
                MascotPhase::Idle => return,
                MascotPhase::WorkingLoop => self.working.as_ref(),
                MascotPhase::CompletedOnce { .. } => self.completed.as_ref(),
            };
            let Some(clip) = clip else { return };
            if clip.frames.is_empty() {
                self.phase = MascotPhase::Idle;
                return;
            }
            let frame_idx = self.frame_index.min(clip.frames.len() - 1);
            let duration = clip.frames[frame_idx].duration;
            let elapsed = self.frame_started.elapsed();
            if elapsed < duration {
                let remaining = duration.saturating_sub(elapsed);
                ctx.request_repaint_after(remaining.max(Duration::from_millis(16)));
                break;
            }

            if elapsed > Duration::from_secs(2) {
                self.frame_started = Instant::now();
            } else {
                self.frame_started += duration;
            }
            match self.phase {
                MascotPhase::Idle => return,
                MascotPhase::WorkingLoop => {
                    self.frame_index = (frame_idx + 1) % clip.frames.len();
                }
                MascotPhase::CompletedOnce { queued } => {
                    if frame_idx + 1 < clip.frames.len() {
                        self.frame_index = frame_idx + 1;
                    } else if self.is_working {
                        self.frame_index = 0;
                        self.phase = if queued {
                            MascotPhase::CompletedOnce { queued: false }
                        } else {
                            MascotPhase::WorkingLoop
                        };
                    } else {
                        self.phase = MascotPhase::Idle;
                        self.frame_index = 0;
                        return;
                    }
                }
            }
        }
    }

    /// Disegna il frame corrente senza bordi, pensato per stare direttamente su sfondo `#0D122C`.
    pub fn show_frameless(&self, ui: &mut egui::Ui, size: f32) {
        let clip = match self.phase {
            MascotPhase::Idle => return,
            MascotPhase::WorkingLoop => self.working.as_ref(),
            MascotPhase::CompletedOnce { .. } => self.completed.as_ref(),
        };
        let Some(clip) = clip else { return };
        let Some(frame) = clip.frames.get(self.frame_index) else {
            return;
        };

        ui.add(egui::Image::new((frame.texture.id(), Vec2::splat(size))));
    }
}

/// Riproduce `marzianetto_3.gif` nello stato vuoto: un giro completo velocizzato
/// seguito da una pausa di 4 secondi prima di ripartire.
pub struct IdleMascot {
    clip: Option<GifClip>,
    frame_index: usize,
    paused_until: Option<Instant>,
    frame_started: Instant,
}

impl Default for IdleMascot {
    fn default() -> Self {
        Self {
            clip: None,
            frame_index: 0,
            paused_until: None,
            frame_started: Instant::now(),
        }
    }
}

impl IdleMascot {
    pub fn show(&mut self, ui: &mut egui::Ui, size: f32) {
        let ctx = ui.ctx().clone();
        if self.clip.is_none() {
            self.clip = Some(GifClip::decode(&ctx, "mascot-idle", IDLE_GIF, IDLE_SPEED));
            self.frame_started = Instant::now();
        }
        let Some(clip) = self.clip.as_ref() else {
            return;
        };
        if clip.frames.is_empty() {
            return;
        }

        let now = Instant::now();
        if let Some(until) = self.paused_until {
            if now >= until {
                self.paused_until = None;
                self.frame_index = 0;
                self.frame_started = now;
            } else {
                let remaining = until.saturating_duration_since(now);
                ctx.request_repaint_after(remaining.max(Duration::from_millis(50)));
            }
        }

        if self.paused_until.is_none() {
            loop {
                let idx = self.frame_index.min(clip.frames.len() - 1);
                let duration = clip.frames[idx].duration;
                let elapsed = self.frame_started.elapsed();
                if elapsed < duration {
                    let remaining = duration.saturating_sub(elapsed);
                    ctx.request_repaint_after(remaining.max(Duration::from_millis(16)));
                    break;
                }
                if elapsed > Duration::from_secs(2) {
                    self.frame_started = Instant::now();
                } else {
                    self.frame_started += duration;
                }
                if idx + 1 < clip.frames.len() {
                    self.frame_index = idx + 1;
                } else {
                    // Fine del ciclo: torna al primo fotogramma e aspetta 4 secondi.
                    self.frame_index = 0;
                    self.paused_until = Some(Instant::now() + IDLE_PAUSE);
                    ctx.request_repaint_after(IDLE_PAUSE);
                    break;
                }
            }
        }

        let frame = &clip.frames[self.frame_index.min(clip.frames.len() - 1)];
        ui.add(egui::Image::new((frame.texture.id(), Vec2::splat(size))));
    }
}

/// Rende trasparente lo sfondo esterno della GIF connesso ai bordi (incluso il
/// leggero dithering intorno a `#0D142F`), eliminando qualsiasi stacco rettangolare
/// senza intaccare i pixel scuri interni (come gli occhi del marzianetto).
fn clear_border_background(img: &mut RgbaImage) {
    let w = img.width() as usize;
    let h = img.height() as usize;
    if w == 0 || h == 0 {
        return;
    }
    let bg = MASCOT_BG;
    let is_bg = |p: [u8; 4]| -> bool {
        if p[3] == 0 {
            return true;
        }
        let dr = p[0] as i32 - bg.r() as i32;
        let dg = p[1] as i32 - bg.g() as i32;
        let db = p[2] as i32 - bg.b() as i32;
        dr * dr + dg * dg + db * db <= 20 * 20
    };

    let mut visited = vec![false; w * h];
    let mut queue = VecDeque::new();
    let push_if_bg = |x: usize,
                      y: usize,
                      img: &RgbaImage,
                      visited: &mut [bool],
                      queue: &mut VecDeque<(usize, usize)>| {
        let idx = y * w + x;
        if !visited[idx] && is_bg(img.get_pixel(x as u32, y as u32).0) {
            visited[idx] = true;
            queue.push_back((x, y));
        }
    };

    for x in 0..w {
        push_if_bg(x, 0, img, &mut visited, &mut queue);
        push_if_bg(x, h - 1, img, &mut visited, &mut queue);
    }
    for y in 0..h {
        push_if_bg(0, y, img, &mut visited, &mut queue);
        push_if_bg(w - 1, y, img, &mut visited, &mut queue);
    }

    while let Some((x, y)) = queue.pop_front() {
        img.get_pixel_mut(x as u32, y as u32).0 = [0, 0, 0, 0];
        if x > 0 {
            push_if_bg(x - 1, y, img, &mut visited, &mut queue);
        }
        if x + 1 < w {
            push_if_bg(x + 1, y, img, &mut visited, &mut queue);
        }
        if y > 0 {
            push_if_bg(x, y - 1, img, &mut visited, &mut queue);
        }
        if y + 1 < h {
            push_if_bg(x, y + 1, img, &mut visited, &mut queue);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gif_assets_decode_with_multiple_frames() {
        let ctx = egui::Context::default();
        let working = GifClip::decode(&ctx, "test-working", WORKING_GIF, WORKING_SPEED);
        let completed = GifClip::decode(&ctx, "test-completed", COMPLETED_GIF, COMPLETED_SPEED);
        let idle = GifClip::decode(&ctx, "test-idle", IDLE_GIF, IDLE_SPEED);
        assert!(working.frames.len() > 1);
        assert!(completed.frames.len() > 1);
        assert!(idle.frames.len() > 1);
    }

    #[test]
    fn phase_transitions_alternate_and_finish_cleanly() {
        let mut player = MascotPlayer::default();
        assert!(!player.is_active());

        player.start();
        assert_eq!(player.phase, MascotPhase::WorkingLoop);
        assert!(player.is_active());

        player.on_photo_completed();
        assert_eq!(
            player.phase,
            MascotPhase::CompletedOnce { queued: false }
        );
        assert!(player.is_shrinking());

        player.on_photo_completed();
        assert_eq!(player.phase, MascotPhase::CompletedOnce { queued: true });

        // Se la compressione finisce mentre la GIF 2 sta andando, la lascia terminare una volta.
        player.finish();
        assert_eq!(
            player.phase,
            MascotPhase::CompletedOnce { queued: false }
        );
        assert!(player.is_active());
    }
}
