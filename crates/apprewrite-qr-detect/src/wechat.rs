//! WeChatQRCode detector on the pure-Rust `tract` backend.
//!
//! The two ONNX networks are the upstream WeChat CV models, converted without
//! retraining (see `models/NOTICE`). The detector network locates candidate
//! symbols; the super-resolution network sharpens small crops before the
//! ZXing fork decodes them. Both stages run inside `wxscan`.
//!
//! This module uses decode results to choose a box without returning their
//! payloads. Attendance-link parsing stays in `apprewrite-platform::scan`.

use wxscan::backend::tract::TractNet;
use wxscan::frame::upright_gray;
use wxscan::wechat_qrcode::{QRCodeResult, WeChatQRCode};

use crate::{Detection, LumaFrame, QrBox, QrDetector};

/// Upstream SSD detector, ONNX, 969 KB.
pub const DETECT_MODEL: &[u8] = include_bytes!("../models/detect.onnx");
/// Upstream super-resolution network, ONNX, 25 KB.
pub const SUPER_RESOLUTION_MODEL: &[u8] = include_bytes!("../models/sr.onnx");

/// A detector backed by the WeChat CNN pipeline.
///
/// `WeChatQRCode` is `Sync` for a `Sync` backend, so the scanner can reuse one
/// instance for fallback detections.
pub struct WeChatDetector {
    scanner: WeChatQRCode<TractNet>,
}

impl WeChatDetector {
    /// Build the detector from the models embedded in this crate.
    pub fn new() -> Result<Self, String> {
        Self::from_models(DETECT_MODEL, SUPER_RESOLUTION_MODEL)
    }

    /// Build the detector from explicit ONNX bytes.
    pub fn from_models(detector_onnx: &[u8], super_resolution_onnx: &[u8]) -> Result<Self, String> {
        let detector = TractNet::from_bytes(detector_onnx)?;
        let super_resolution = TractNet::from_bytes(super_resolution_onnx)?;
        Ok(Self {
            scanner: WeChatQRCode::new(Some(detector), Some(super_resolution)),
        })
    }

    /// True when both CNN stages are loaded.
    pub fn has_models(&self) -> bool {
        self.scanner.has_detector() && self.scanner.has_super_resolution()
    }
}

impl QrDetector for WeChatDetector {
    fn detect(&self, frame: LumaFrame<'_>) -> Option<Detection> {
        if !frame.is_valid() {
            return None;
        }
        // The camera Y plane is strided and in sensor orientation. Rotation is
        // left at zero so the returned box stays in frame coordinates. Any
        // preview overlay must map those coordinates to the displayed image.
        let (gray, width, height) =
            upright_gray(frame.luma, frame.width, frame.height, frame.row_stride, 0);

        let (results, candidates) = self
            .scanner
            .detect_and_decode_gray_with_candidates(&gray, width, height);

        // A decoded result is the strongest signal. If the CNN saw a symbol
        // but the decoder could not read it, returning the candidate box is
        // exactly what the zoom guide needs.
        let (points, confidence) = match best_result(&results) {
            Some(result) => (result.points, 100),
            None => (largest_quad(&candidates)?, 50),
        };
        let bounds = bounds_of(points, width as u32, height as u32)?;
        Some(Detection::new(bounds, confidence))
    }
}

fn best_result(results: &[QRCodeResult]) -> Option<&QRCodeResult> {
    results.iter().max_by(|left, right| {
        quad_area(left.points)
            .partial_cmp(&quad_area(right.points))
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

fn largest_quad(candidates: &[[(f32, f32); 4]]) -> Option<[(f32, f32); 4]> {
    candidates.iter().copied().max_by(|left, right| {
        quad_area(*left)
            .partial_cmp(&quad_area(*right))
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

/// Area of the quadrangle, used only to rank multiple symbols.
fn quad_area(points: [(f32, f32); 4]) -> f32 {
    let mut sum = 0.0;
    for index in 0..4 {
        let (x1, y1) = points[index];
        let (x2, y2) = points[(index + 1) % 4];
        sum += x1 * y2 - x2 * y1;
    }
    (sum / 2.0).abs()
}

/// Axis-aligned box containing the four corners, clamped to the frame.
fn bounds_of(points: [(f32, f32); 4], width: u32, height: u32) -> Option<QrBox> {
    let (mut left, mut top) = (f32::MAX, f32::MAX);
    let (mut right, mut bottom) = (f32::MIN, f32::MIN);
    for (x, y) in points {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        left = left.min(x);
        top = top.min(y);
        right = right.max(x);
        bottom = bottom.max(y);
    }
    let max_x = width.saturating_sub(1);
    let max_y = height.saturating_sub(1);
    let clamp_x = |value: f32| value.round().clamp(0.0, max_x as f32) as u32;
    let clamp_y = |value: f32| value.round().clamp(0.0, max_y as f32) as u32;
    QrBox::new(clamp_x(left), clamp_y(top), clamp_x(right), clamp_y(bottom))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QrDetector;
    use qrcode::Color;

    fn render(text: &str, scale: usize, quiet: usize) -> (Vec<u8>, usize, usize) {
        let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
        let modules = code.width();
        let side = (modules + quiet * 2) * scale;
        let colors = code.to_colors();
        let mut luma = vec![255u8; side * side];
        for y in 0..modules {
            for x in 0..modules {
                if colors[y * modules + x] == Color::Dark {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let px = (quiet + x) * scale + dx;
                            let py = (quiet + y) * scale + dy;
                            luma[py * side + px] = 0;
                        }
                    }
                }
            }
        }
        (luma, side, side)
    }

    #[test]
    fn bounds_cover_the_quad_and_clamp() {
        let bounds = bounds_of(
            [(10.0, 20.0), (80.0, 20.0), (80.0, 90.0), (10.0, 90.0)],
            100,
            100,
        )
        .expect("valid quad");
        assert_eq!(bounds, QrBox::new(10, 20, 80, 90).unwrap());

        let clamped = bounds_of(
            [
                (-10.0, -10.0),
                (200.0, -10.0),
                (200.0, 200.0),
                (-10.0, 200.0),
            ],
            100,
            100,
        )
        .expect("still a box after clamping");
        assert_eq!(clamped, QrBox::new(0, 0, 99, 99).unwrap());
    }

    #[test]
    fn area_ranks_quads() {
        let small = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let large = [(0.0, 0.0), (20.0, 0.0), (20.0, 20.0), (0.0, 20.0)];
        assert!(quad_area(large) > quad_area(small));
    }

    #[test]
    #[ignore = "loads the CNN models and runs inference; run explicitly"]
    fn detects_a_rendered_qr() {
        let (luma, width, height) = render(
            "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token=test",
            6,
            4,
        );
        let frame = LumaFrame::new(&luma, width, height, width).unwrap();
        let detector = WeChatDetector::new().expect("models");
        assert!(detector.has_models());
        let detection = detector.detect(frame).expect("QR should be located");
        assert!(detection.bounds.side() > 0);
        assert!(detection.bounds.x2 <= width as u32);
        assert!(detection.bounds.y2 <= height as u32);
    }

    /// The dense class QR carries a 421-character link in an 81x81 module grid,
    /// which a classroom-distance 1080p frame reduces to roughly 2-3 px per
    /// module. This renders it at 3 px per module with sensor-like noise, the
    /// case the CNN detector exists for.
    #[test]
    #[ignore = "loads the CNN models and runs inference; run explicitly"]
    fn detects_a_small_noisy_qr() {
        const SCALE: usize = 3;
        let long_link = format!(
            "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token={}",
            "a".repeat(360)
        );
        let (luma, width, height) = render(&long_link, SCALE, 4);
        let mut noisy = luma.clone();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for pixel in noisy.iter_mut() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let noise = ((seed >> 33) % 81) as i32 - 40;
            *pixel = (*pixel as i32 + noise).clamp(0, 255) as u8;
        }
        let frame = LumaFrame::new(&noisy, width, height, width).unwrap();
        let detector = WeChatDetector::new().expect("models");
        let detection = detector.detect(frame).expect("QR should be located");
        // The box must cover the symbol body, not just a corner of it.
        assert!(
            detection.bounds.side() >= (width as f32 * 0.5) as u32,
            "box {:?} is too small for a {width}x{height} frame",
            detection.bounds
        );
    }
}
