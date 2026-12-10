//! Attendance idle splash: the bundled dance GIF framed by four scrolling
//! "NPGO RUST" corner ribbons over gently falling purple snow.
//!
//! Everything expensive happens once: the GIF is decoded on a background
//! thread and uploaded as one texture per frame, and the snowflake is
//! rasterised into a small texture so the whole snowfall is a single mesh.

use std::collections::hash_map::DefaultHasher;
use std::f32::consts::{PI, TAU};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use egui::epaint::{Shadow, TextShape, Vertex};
use egui::{
    Align2, Color32, ColorImage, Context, CornerRadius, Id, Mesh, Painter, Pos2, Rect, Shape,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};

use apprewrite_theme as theme;

const GIF: &[u8] = include_bytes!("../../assets/evernight-dance.gif");
const RIBBON_TEXT: &str = "NPGO RUST  \u{2022}  ";
const FLAKES: u32 = 40;

/// Which part of the scene changes with the check-in state.
pub struct Scene {
    /// Frame and ribbon colour.
    pub accent: Color32,
    /// A check-in is in flight: dim the dancer and spin a loader over it.
    pub working: bool,
    /// Ribbon speed multiplier.
    pub speed: f32,
    /// Dancer size multiplier, `1.0` for the fitted size.
    pub scale: f32,
    /// Magnification of a custom picture inside its rounded frame, `1.0` for
    /// the fitted size. The bundled animation ignores this.
    pub image_zoom: f32,
    /// Pan of a zoomed custom picture, each axis `-1.0..=1.0` of the crop
    /// slack at the current zoom. The bundled animation ignores this.
    pub pan: Vec2,
    /// Size of the fixed-size details (ribbons, snow, frame) relative to the
    /// real splash. `1.0` on the Attendance page, smaller in previews.
    pub zoom: f32,
}

/// Smallest and largest dancer size multipliers the painter honours.
pub const SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.3..=2.5;

/// Smallest and largest in-frame magnification for a custom picture.
pub const IMAGE_ZOOM_RANGE: std::ops::RangeInclusive<f32> = 1.0..=2.5;

/// How far (in source UV) a zoomed picture can be panned before an edge shows:
/// `0` at 1x, approaching `0.5` as the crop collapses to its centre.
pub fn pan_slack(zoom: f32) -> f32 {
    0.5 - 0.5 / zoom.max(1.0)
}

/// Record the size of the real Attendance splash area so previews can match
/// its proportions.
pub fn remember_stage(ctx: &Context, size: Vec2) {
    ctx.data_mut(|data| data.insert_temp(stage_id(), size));
}

/// Last recorded Attendance splash size, or an estimate from the screen size
/// (minus header and bottom bar) when that page has not been shown yet.
pub fn stage_size(ctx: &Context) -> Vec2 {
    ctx.data(|data| data.get_temp::<Vec2>(stage_id()))
        .unwrap_or_else(|| {
            let screen = ctx.content_rect().size();
            vec2(screen.x, (screen.y - 200.0).max(320.0))
        })
}

fn stage_id() -> Id {
    Id::unique("attendance-dance-stage")
}

/// Paints the splash into `rect` and returns the rect the dancer occupies.
/// `custom` replaces the bundled GIF with the student's own animation or still
/// image when present.
pub fn paint(ui: &Ui, rect: Rect, scene: &Scene, custom: Option<&[u8]>) -> Rect {
    let ctx = ui.ctx().clone();
    // Clip to `rect` itself (not the scroll area's clip): the splash may extend past page margins.
    let mut painter = ui.painter().clone();
    painter.set_clip_rect(rect);
    let time = ui.input(|input| input.time) as f32;

    painter.rect_filled(
        rect,
        CornerRadius::ZERO,
        theme::primary().gamma_multiply(0.07),
    );
    paint_snow(&painter, rect, time, scene.zoom, &snowflake(&ctx));

    let scale = scene.scale.clamp(*SCALE_RANGE.start(), *SCALE_RANGE.end());
    let radius = CornerRadius::same((18.0 * scene.zoom).round().clamp(2.0, 18.0) as u8);
    // Fit the picture into a stage-relative box that is not forced square: a
    // portrait picture can use the page's height. An oversize card is cropped
    // by the clip rather than shrunk back, so every size-slider step stays visible.
    let box_size = vec2(rect.width() * 0.62, rect.height() * 0.55) * scale;
    let box_size = box_size.max(vec2(1.0, 1.0));
    let dancer = match frames(&ctx, custom) {
        Some(frames) => {
            let aspect = frames.size.x / frames.size.y.max(1.0);
            let size = if aspect >= box_size.x / box_size.y.max(1.0) {
                vec2(box_size.x, box_size.x / aspect)
            } else {
                vec2(box_size.y * aspect, box_size.y)
            };
            let dancer = Rect::from_center_size(rect.center(), size);
            paint_frame_shadow(&painter, dancer, scene.accent, radius, scene.zoom);
            let texture = frames.at(time);
            // A custom picture can be magnified and panned inside its frame: the
            // source rect keeps the picture's aspect, so it is cropped, never
            // stretched; the bundled animation always shows its full frame.
            let uv = if custom.is_some() {
                crop_uv(scene.image_zoom, scene.pan)
            } else {
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
            };
            egui::Image::from_texture(egui::load::SizedTexture::from_handle(texture))
                .uv(uv)
                .corner_radius(radius)
                .paint_at(ui, dancer);
            dancer
        }
        None => {
            let dancer = Rect::from_center_size(rect.center(), Vec2::splat(box_size.min_elem()));
            paint_frame_shadow(&painter, dancer, scene.accent, radius, scene.zoom);
            painter.rect_filled(dancer, radius, Color32::BLACK);
            dancer
        }
    };
    painter.rect_stroke(
        dancer,
        radius,
        Stroke::new((2.0 * scene.zoom).max(1.0), scene.accent),
        StrokeKind::Outside,
    );

    if scene.working {
        painter.rect_filled(dancer, radius, Color32::from_black_alpha(140));
        let radius = dancer.width().min(dancer.height()) * 0.16;
        let start = time * 4.5;
        let arc: Vec<Pos2> = (0..=32)
            .map(|step| {
                dancer.center() + Vec2::angled(start + PI * 1.2 * step as f32 / 32.0) * radius
            })
            .collect();
        painter.add(Shape::line(arc, Stroke::new(3.5, theme::accent())));
    }

    paint_ribbons(&painter, rect, time, scene);
    dancer
}

fn paint_frame_shadow(
    painter: &Painter,
    rect: Rect,
    accent: Color32,
    radius: CornerRadius,
    zoom: f32,
) {
    let shadow = Shadow {
        offset: [0, (8.0 * zoom).round() as i8],
        blur: (28.0 * zoom).round().max(1.0) as u8,
        spread: (2.0 * zoom).round() as u8,
        color: accent.gamma_multiply(0.45),
    };
    painter.add(shadow.as_shape(rect, radius));
}

/// Source rectangle of a custom picture for its in-frame zoom and pan: it takes an
/// equal fraction of each axis, so the picture keeps its aspect and is cropped, never stretched.
fn crop_uv(zoom: f32, pan: Vec2) -> Rect {
    let zoom = zoom.clamp(*IMAGE_ZOOM_RANGE.start(), *IMAGE_ZOOM_RANGE.end());
    let half = 0.5 / zoom;
    let slack = pan_slack(zoom);
    let center = pos2(
        0.5 + pan.x.clamp(-1.0, 1.0) * slack,
        0.5 + pan.y.clamp(-1.0, 1.0) * slack,
    );
    Rect::from_min_max(center - Vec2::splat(half), center + Vec2::splat(half))
}

// ---------------------------------------------------------------- ribbons

/// One diagonal band across each corner. `read` is the text direction and
/// `sign` whether the text travels with (+1) or against (-1) it, so the four
/// bands circulate clockwise around the screen.
fn paint_ribbons(painter: &Painter, rect: Rect, time: f32, scene: &Scene) {
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let corners = [
        (rect.left_top(), vec2(s, s), vec2(s, -s), 1.0),
        (rect.right_top(), vec2(-s, s), vec2(s, s), 1.0),
        (rect.right_bottom(), vec2(-s, -s), vec2(s, -s), -1.0),
        (rect.left_bottom(), vec2(s, -s), vec2(s, s), -1.0),
    ];

    let zoom = scene.zoom;
    let galley = painter.layout_no_wrap(
        RIBBON_TEXT.to_owned(),
        theme::font_bold(12.0 * zoom),
        theme::on_primary(),
    );
    let spacing = galley.size().x.max(1.0);
    let inset = (rect.width().min(rect.height()) * 0.2).clamp(56.0 * zoom, 110.0 * zoom);
    let half_width = galley.size().y * 0.5 + 7.0 * zoom;
    let reach = inset + half_width * 2.0;
    let units = (reach * 2.0 / spacing).ceil() as i32 + 1;
    let fill = scene.accent;
    let edge = Stroke::new((1.5 * zoom).max(0.5), theme::accent().gamma_multiply(0.9));

    for (corner, inward, read, sign) in corners {
        let centre = corner + inward * inset;
        let across = inward * half_width;
        let along = read * reach;
        painter.add(Shape::convex_polygon(
            vec![
                centre - along - across,
                centre + along - across,
                centre + along + across,
                centre - along + across,
            ],
            fill,
            Stroke::NONE,
        ));
        for side in [-1.0, 1.0] {
            let offset = across * side;
            painter.line_segment([centre - along + offset, centre + along + offset], edge);
        }

        let angle = read.y.atan2(read.x);
        let shift = (time * 34.0 * zoom * scene.speed * sign).rem_euclid(spacing);
        for unit in -units..=units {
            let at = centre + read * (unit as f32 * spacing + shift);
            let pos = at - galley.size() * 0.5;
            painter.add(
                TextShape::new(pos, galley.clone(), theme::on_primary())
                    .with_angle_and_anchor(angle, Align2::CENTER_CENTER),
            );
        }
    }
}

// ------------------------------------------------------------------- snow

fn paint_snow(painter: &Painter, rect: Rect, time: f32, zoom: f32, flake: &TextureHandle) {
    let mut mesh = Mesh::with_texture(flake.id());
    let purple = theme::primary();
    for index in 0..FLAKES {
        let random = |salt: u32| hash01(index.wrapping_mul(97).wrapping_add(salt));
        let depth = random(1);
        let size = (9.0 + 17.0 * depth) * zoom;
        let travel = rect.height() + size * 2.0;
        let fall = (14.0 + 34.0 * depth) * zoom;
        let y = rect.top() - size + (random(2) * travel + time * fall).rem_euclid(travel);
        let sway =
            (time * (0.35 + 0.5 * random(3)) + random(4) * TAU).sin() * (5.0 + 9.0 * depth) * zoom;
        let x = rect.left() + random(5) * rect.width() + sway;
        let angle = random(6) * TAU + time * (random(7) - 0.5) * 1.1;
        let color = purple
            .lerp_to_gamma(Color32::WHITE, 0.4 * random(8))
            .gamma_multiply(0.3 + 0.5 * depth);
        add_quad(&mut mesh, pos2(x, y), size, angle, color);
    }
    painter.add(Shape::mesh(mesh));
}

fn add_quad(mesh: &mut Mesh, centre: Pos2, size: f32, angle: f32, color: Color32) {
    let base = mesh.vertices.len() as u32;
    let (sin, cos) = angle.sin_cos();
    let half = size * 0.5;
    for (dx, dy, u, v) in [
        (-half, -half, 0.0, 0.0),
        (half, -half, 1.0, 0.0),
        (half, half, 1.0, 1.0),
        (-half, half, 0.0, 1.0),
    ] {
        mesh.vertices.push(Vertex {
            pos: centre + vec2(dx * cos - dy * sin, dx * sin + dy * cos),
            uv: pos2(u, v),
            color,
        });
    }
    mesh.add_triangle(base, base + 1, base + 2);
    mesh.add_triangle(base, base + 2, base + 3);
}

/// Cheap integer hash mapped to 0..=1, so every flake keeps a stable path.
fn hash01(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 13;
    x = x.wrapping_mul(0xC2B2_AE35);
    x ^= x >> 16;
    (x & 0xFFFF) as f32 / 65535.0
}

/// A six-armed white snowflake, tinted per flake through vertex colours.
fn snowflake(ctx: &Context) -> TextureHandle {
    let id = Id::unique("attendance-snowflake-texture");
    if let Some(texture) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
        return texture;
    }
    let texture = ctx.load_texture(
        "attendance-snowflake",
        snowflake_image(),
        TextureOptions::LINEAR,
    );
    ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
    texture
}

fn snowflake_image() -> ColorImage {
    const SIZE: usize = 48;
    let centre = pos2(SIZE as f32 / 2.0, SIZE as f32 / 2.0);
    let radius = SIZE as f32 / 2.0 - 2.0;
    let mut segments = Vec::new();
    for arm in 0..6 {
        let angle = arm as f32 * TAU / 6.0;
        let direction = Vec2::angled(angle);
        segments.push((centre, centre + direction * radius));
        for (at, length) in [(0.45, 0.3), (0.7, 0.2)] {
            let root = centre + direction * radius * at;
            for side in [-1.0, 1.0] {
                let branch = Vec2::angled(angle + side * PI / 3.0);
                segments.push((root, root + branch * radius * length));
            }
        }
    }
    let pixels = (0..SIZE * SIZE)
        .map(|index| {
            let point = pos2((index % SIZE) as f32 + 0.5, (index / SIZE) as f32 + 0.5);
            let distance = segments
                .iter()
                .map(|&(a, b)| segment_distance(point, a, b))
                .fold(f32::MAX, f32::min);
            let alpha = (2.2 - distance).clamp(0.0, 1.0);
            Color32::from_white_alpha((alpha * 255.0) as u8)
        })
        .collect();
    ColorImage::new([SIZE, SIZE], pixels)
}

fn segment_distance(point: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((point - a).dot(ab) / ab.length_sq().max(f32::EPSILON)).clamp(0.0, 1.0);
    (point - (a + ab * t)).length()
}

// -------------------------------------------------------------------- gif

struct Frames {
    textures: Vec<TextureHandle>,
    /// Cumulative end time of each frame, in seconds.
    ends: Vec<f32>,
    size: Vec2,
}

impl Frames {
    fn at(&self, time: f32) -> &TextureHandle {
        let total = self.ends.last().copied().unwrap_or(1.0);
        let t = time.rem_euclid(total);
        let index = self.ends.iter().position(|&end| t < end).unwrap_or(0);
        &self.textures[index]
    }
}

type Decoded = Vec<(ColorImage, f32)>;

/// The most recently decoded source, tagged with its content hash. Only one
/// splash source is shown at a time, so a single slot is enough.
static DECODED: Mutex<Option<(u64, Decoded)>> = Mutex::new(None);
static DECODING: AtomicBool = AtomicBool::new(false);

/// Stable content hash so a replaced splash decodes once and a re-picked
/// identical file reuses the uploaded textures.
fn source_key(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// The uploaded GIF frames, or `None` while they are still being decoded.
fn frames(ctx: &Context, custom: Option<&[u8]>) -> Option<Arc<Frames>> {
    let (key, source) = match custom {
        Some(bytes) => (source_key(bytes), bytes.to_vec()),
        None => (0, GIF.to_vec()),
    };
    let id = Id::unique(("attendance-dance-frames", key));
    if let Some(frames) = ctx.data(|data| data.get_temp::<Arc<Frames>>(id)) {
        return Some(frames);
    }
    let cached = DECODED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    let decoded = match cached {
        Some((cached_key, decoded)) if cached_key == key => Some(decoded),
        _ => None,
    };
    let Some(decoded) = decoded else {
        if !DECODING.swap(true, Ordering::AcqRel) {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let decoded = decode(&source).unwrap_or_default();
                *DECODED.lock().unwrap_or_else(PoisonError::into_inner) = Some((key, decoded));
                DECODING.store(false, Ordering::Release);
                ctx.request_repaint();
            });
        }
        return None;
    };
    let size = decoded
        .first()
        .map(|(image, _)| vec2(image.size[0] as f32, image.size[1] as f32))?;
    let mut elapsed = 0.0;
    let mut ends = Vec::with_capacity(decoded.len());
    let textures = decoded
        .into_iter()
        .enumerate()
        .map(|(index, (image, delay))| {
            elapsed += delay;
            ends.push(elapsed);
            ctx.load_texture(
                format!("attendance-dance-{key}-{index}"),
                image,
                TextureOptions::LINEAR,
            )
        })
        .collect();
    let frames = Arc::new(Frames {
        textures,
        ends,
        size,
    });
    ctx.data_mut(|data| data.insert_temp(id, frames.clone()));
    Some(frames)
}

/// Decode an animated GIF, or fall back to a still PNG/JPEG when the picked
/// file is not animated.
fn decode(bytes: &[u8]) -> Option<Decoded> {
    if let Some(frames) = decode_gif(bytes).filter(|frames| !frames.is_empty()) {
        return Some(frames);
    }
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Some(vec![(
        ColorImage::from_rgba_unmultiplied(size, image.as_raw()),
        1.0,
    )])
}

fn decode_gif(bytes: &[u8]) -> Option<Decoded> {
    use image::AnimationDecoder;

    let decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    let frames = decoder.into_frames().collect_frames().ok()?;
    Some(
        frames
            .into_iter()
            .map(|frame| {
                let (numerator, denominator) = frame.delay().numer_denom_ms();
                let delay = if denominator == 0 {
                    0.1
                } else {
                    numerator as f32 / denominator as f32 / 1000.0
                };
                let buffer = frame.into_buffer();
                let size = [buffer.width() as usize, buffer.height() as usize];
                (
                    ColorImage::from_rgba_unmultiplied(size, buffer.as_raw()),
                    delay.max(0.02),
                )
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_gif_decodes_into_timed_frames() {
        let frames = decode(GIF).expect("bundled GIF decodes");
        assert!(frames.len() > 1);
        assert!(
            frames
                .iter()
                .all(|(image, delay)| image.size[0] > 0 && *delay > 0.0)
        );
    }

    #[test]
    fn snowflake_has_ink_in_the_middle_and_clear_corners() {
        let image = snowflake_image();
        let [width, _] = image.size;
        assert!(image.pixels[width * width / 2 + width / 2].a() > 200);
        assert_eq!(image.pixels[0].a(), 0);
    }

    #[test]
    fn custom_picture_crop_keeps_aspect_and_stays_inside_the_texture() {
        let full = crop_uv(1.0, vec2(0.0, 0.0));
        assert!((full.width() - 1.0).abs() < 1e-5 && (full.height() - 1.0).abs() < 1e-5);
        assert!((full.min.x).abs() < 1e-5 && (full.min.y).abs() < 1e-5);

        for (zoom, pan) in [
            (2.0, vec2(0.0, 0.0)),
            (2.5, vec2(1.0, 1.0)),
            (2.5, vec2(-1.0, 1.0)),
        ] {
            let uv = crop_uv(zoom, pan);
            assert!(
                (uv.width() - uv.height()).abs() < 1e-5,
                "the crop stays square in UV space, so the picture keeps its aspect"
            );
            assert!((uv.width() - 1.0 / zoom).abs() < 1e-5);
            assert!(uv.min.x >= -1e-5 && uv.min.y >= -1e-5);
            assert!(uv.max.x <= 1.0 + 1e-5 && uv.max.y <= 1.0 + 1e-5);
        }
    }

    #[test]
    fn pan_slack_grows_with_zoom_and_is_zero_at_one() {
        assert_eq!(pan_slack(1.0), 0.0);
        assert!(pan_slack(2.0) > 0.0);
        assert!(pan_slack(2.5) > pan_slack(2.0));
        assert!(pan_slack(2.5) < 0.5);
        // Values below 1 are treated as fitted, never negative.
        assert_eq!(pan_slack(0.2), 0.0);
    }
}
