//! Zoom and lens guidance for the camera QR scanner.
//!
//! Standalone policy with no Camera2 or JNI types. It takes the detector's
//! [`Detection`], frame size and camera limits. The live scanner computes and
//! applies its own policy in `QrScanActivity` rather than calling this module.
//!
//! The policy caps the requested ratio at `MAX_STEP` before clamping to the
//! camera limits. It recommends recentering instead of chasing off-centre codes.
//!
//! # Lens switching
//!
//! Android 9 (API 28) introduced logical multi-camera devices, and not every
//! device exposes the same physical configuration. This module therefore takes
//! the telephoto facts as `Option`s:
//!
//! - `tele_ratio` is the field-of-view ratio of a usable telephoto lens.
//! - `tele_max_zoom` is the reach of that lens in main-lens units.
//!
//! On supported logical cameras, `CONTROL_ZOOM_RATIO` (API 30+) lets the HAL
//! hand over lenses without reopening a separate camera. A separate tele
//! camera ID is a fallback that can interrupt the preview.

use apprewrite_qr_detect::{Detection, FrameSize};

/// Fraction of the frame's short side the code should occupy after zooming.
///
/// Filling more than this makes hand shake and the quiet zone expensive; filling
/// less leaves modules too small for the decoder.
pub const TARGET_FILL: f32 = 0.55;

/// Do not start a zoom for a change smaller than this ratio.
const MIN_STEP: f32 = 1.12;

/// Largest ratio step before the target is clamped to the camera limits.
const MAX_STEP: f32 = 2.0;

/// A code farther than this fraction of the short side from the centre is not
/// safe to chase with centred zoom; ask the user to move instead.
const MAX_OFFSET: f32 = 0.22;

/// When the code already fills more than this, zoom back out.
const MAX_FILL: f32 = 0.80;

const DEADBAND: f32 = 0.01;

/// Which physical lens should produce the requested field of view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lens {
    /// The main/wide back camera.
    Main,
    /// A separate telephoto back camera, when the device exposes one.
    Tele,
}

/// Camera facts the guide needs, all in main-lens zoom units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraView {
    /// Current zoom in main-lens units.
    pub zoom: f32,
    /// Auto-search floor: the zoom the scanner returns to when idle. Usually
    /// `max(1.0, min_zoom)`.
    pub floor_zoom: f32,
    /// Highest zoom the camera supports (in main-lens units).
    pub max_zoom: f32,
    /// Highest zoom the scanner may pick on its own.
    pub auto_cap: f32,
    /// Field-of-view ratio of a usable telephoto lens, if any.
    pub tele_ratio: Option<f32>,
    /// Telephoto reach in main-lens units, if a tele lens is available.
    pub tele_max_zoom: Option<f32>,
}

/// A target zoom and the lens that should serve it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomPlan {
    /// Target zoom in main-lens units.
    pub zoom: f32,
    /// Lens the scanner should be using at that zoom.
    pub lens: Lens,
}

impl ZoomPlan {
    /// The zoom to request from the open camera, in that camera's own units.
    ///
    /// On the main lens this is just [`Self::zoom`]; on the tele lens the
    /// main-lens zoom is divided by the tele ratio.
    pub fn camera_zoom(self, view: &CameraView) -> f32 {
        match self.lens {
            Lens::Main => self.zoom,
            Lens::Tele => {
                let ratio = view.tele_ratio.unwrap_or(1.0).max(0.01);
                self.zoom / ratio
            }
        }
    }
}

/// What the scanner should do with the current detection.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Guidance {
    /// A zoom/lens change, or `None` when the current view is good enough.
    pub zoom: Option<ZoomPlan>,
    /// True when the code is too far from the frame centre for centred zoom to
    /// keep it in view. The scanner should prompt the user to move the camera
    /// rather than zoom.
    pub recenter: bool,
}

/// Decide whether to zoom and on which lens.
///
/// Returns the default (no action) for a malformed frame or camera view, a
/// zero-sized code, or a zoom change inside the deadband.
pub fn guide(detection: &Detection, frame: FrameSize, camera: &CameraView) -> Guidance {
    if !frame.is_valid() || !camera_is_valid(camera) {
        return Guidance::default();
    }
    let bounds = detection.bounds;
    let side = bounds.side() as f32;
    if side < 1.0 {
        return Guidance::default();
    }

    let short = frame.short_side() as f32;
    let (center_x, center_y) = bounds.center();
    let offset = ((center_x - frame.width as f32 / 2.0).abs())
        .max((center_y - frame.height as f32 / 2.0).abs());
    if offset > short * MAX_OFFSET {
        return Guidance {
            zoom: None,
            recenter: true,
        };
    }

    let fill = side / short;
    if (TARGET_FILL..=MAX_FILL).contains(&fill) {
        return Guidance::default();
    }

    // The ratio is the same for zoom-in and zoom-out: `TARGET_FILL / fill`.
    let ratio = TARGET_FILL / fill;
    if (1.0 / MIN_STEP..=MIN_STEP).contains(&ratio) {
        return Guidance::default();
    }
    let ratio = ratio.clamp(1.0 / MAX_STEP, MAX_STEP);
    let ceiling = camera.max_zoom.min(camera.auto_cap).max(camera.floor_zoom);
    let target = (camera.zoom * ratio).clamp(camera.floor_zoom, ceiling);
    if (target - camera.zoom).abs() < DEADBAND {
        return Guidance::default();
    }

    Guidance {
        zoom: Some(ZoomPlan {
            zoom: target,
            lens: choose_lens(target, camera),
        }),
        recenter: false,
    }
}

fn camera_is_valid(camera: &CameraView) -> bool {
    camera.zoom.is_finite()
        && camera.zoom > 0.0
        && camera.floor_zoom.is_finite()
        && camera.floor_zoom > 0.0
        && camera.max_zoom.is_finite()
        && camera.max_zoom >= camera.floor_zoom
        && camera.auto_cap.is_finite()
        && camera.auto_cap > 0.0
}

fn choose_lens(target: f32, camera: &CameraView) -> Lens {
    match (camera.tele_ratio, camera.tele_max_zoom) {
        (Some(ratio), Some(reach))
            if ratio.is_finite() && ratio > 1.0 && reach >= target && target >= ratio =>
        {
            Lens::Tele
        }
        _ => Lens::Main,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apprewrite_qr_detect::QrBox;

    fn frame(side: u32) -> FrameSize {
        FrameSize {
            width: side,
            height: side,
        }
    }

    fn camera() -> CameraView {
        CameraView {
            zoom: 1.0,
            floor_zoom: 1.0,
            max_zoom: 10.0,
            auto_cap: 6.0,
            tele_ratio: None,
            tele_max_zoom: None,
        }
    }

    fn centred(side: u32, frame_side: u32) -> Detection {
        let left = (frame_side - side) / 2;
        Detection::new(
            QrBox::new(left, left, left + side, left + side).unwrap(),
            90,
        )
    }

    #[test]
    fn zooms_toward_a_small_centred_code_in_bounded_steps() {
        let guidance = guide(&centred(100, 1000), frame(1000), &camera());
        let plan = guidance.zoom.expect("a small code should zoom in");
        assert_eq!(plan.lens, Lens::Main);
        assert!(
            (plan.zoom - 2.0).abs() < 0.001,
            "one step must not exceed MAX_STEP: {plan:?}"
        );
    }

    #[test]
    fn a_code_at_the_target_fill_needs_no_change() {
        let guidance = guide(&centred(550, 1000), frame(1000), &camera());
        assert_eq!(guidance, Guidance::default());
    }

    #[test]
    fn a_code_filling_the_frame_is_zoomed_back_out() {
        let mut view = camera();
        view.zoom = 2.0;
        let guidance = guide(&centred(950, 1000), frame(1000), &view);
        let plan = guidance.zoom.expect("an oversized code should zoom out");
        assert!(plan.zoom < view.zoom);
        assert!(plan.zoom >= view.floor_zoom);
    }

    #[test]
    fn tele_is_chosen_only_when_its_ratio_is_reached() {
        let mut view = camera();
        view.zoom = 2.0;
        view.tele_ratio = Some(3.0);
        view.tele_max_zoom = Some(9.0);
        let guidance = guide(&centred(200, 1000), frame(1000), &view);
        let plan = guidance.zoom.expect("a small code should zoom in");
        assert_eq!(plan.lens, Lens::Tele);
        assert!((plan.camera_zoom(&view) - plan.zoom / 3.0).abs() < 0.001);

        view.tele_ratio = Some(5.0);
        let guidance = guide(&centred(200, 1000), frame(1000), &view);
        let plan = guidance.zoom.expect("still a small code");
        assert_eq!(plan.lens, Lens::Main, "target below the tele ratio");
    }

    #[test]
    fn off_centre_codes_ask_for_a_recenter_instead_of_zoom() {
        // Right edge of a 1000 px frame; centred zoom would crop it away.
        let bounds = QrBox::new(900, 400, 990, 490).unwrap();
        let guidance = guide(&Detection::new(bounds, 90), frame(1000), &camera());
        assert!(guidance.recenter);
        assert!(guidance.zoom.is_none());
    }

    #[test]
    fn malformed_inputs_are_ignored() {
        let detection = centred(100, 1000);
        assert_eq!(
            guide(
                &detection,
                FrameSize {
                    width: 0,
                    height: 0
                },
                &camera()
            ),
            Guidance::default()
        );
        let mut broken = camera();
        broken.zoom = f32::NAN;
        assert_eq!(guide(&detection, frame(1000), &broken), Guidance::default());
    }
}
