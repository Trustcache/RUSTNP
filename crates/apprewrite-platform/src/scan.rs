//! Attendance QR scanning.
//!
//! The shipped Cordova screen scans a class QR code whose text is
//! `sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token=<token>` and then
//! navigates to `<text>&Redirect=3`. The native port keeps the same parsing
//! rules: only the two known attendance deep links are accepted, and only the
//! `Token` query value is used. The raw text never opens a URL.
//!
//! Android decodes with `rxing` (pure Rust) from the camera Y plane; the Java
//! `QrScanActivity` calls `nativeScanFrame` and the app's frame loop consumes
//! the decoded text from a take-once slot. Host builds have no camera integration.

use std::sync::Mutex;
#[cfg(any(target_os = "android", target_os = "ios"))]
use std::sync::atomic::{AtomicBool, Ordering};

/// Runtime flags for experimental QR scanner speedups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanOptions {
    /// Enable the on-device neural QR locator.
    pub enhanced_detection: bool,
    /// Center AF/AE region, tap AF trigger, and >=1080p capture.
    pub speedup_cam: bool,
    /// Fast `GlobalHistogramBinarizer` first pass on the full frame before
    /// `HybridBinarizer` fallback.
    pub decode_speedup: bool,
}

#[cfg(any(target_os = "android", target_os = "ios"))]
static SPEEDUP_CAM: AtomicBool = AtomicBool::new(false);
#[cfg(any(target_os = "android", target_os = "ios"))]
static DECODE_SPEEDUP: AtomicBool = AtomicBool::new(false);

#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) fn set_speedup_flags(options: ScanOptions) {
    SPEEDUP_CAM.store(options.speedup_cam, Ordering::Relaxed);
    DECODE_SPEEDUP.store(options.decode_speedup, Ordering::Relaxed);
}

/// Scheme and host/path of the attendance deep link produced by the class QR.
pub const ATTENDANCE_SCHEME: &str = "sg.edu.np.npgo";
pub const ATTENDANCE_HOST: &str = "NPGo";
pub const ATTENDANCE_PATH: &str = "/AttendanceRedirect_Login";
/// Web form of the same link, accepted because the site can print it directly.
pub const ATTENDANCE_WEB_HOST: &str = "osapps.np.edu.sg";
pub const ATTENDANCE_WEB_PATH: &str = "/NPGo/AttendanceRedirect_Login";
/// Attendance tokens are opaque server values; this only bounds pathological
/// input before it enters the request path.
pub const MAX_TOKEN_LEN: usize = 4096;

/// First scan text waiting for the app's frame loop. A scan that arrives
/// while another is pending is ignored: the slot stays take-once and the
/// scanner is modal, so the first result is the one the user saw.
static SCAN_RESULT: Mutex<Option<String>> = Mutex::new(None);

/// Take the pending scan text, if any. Polled by the app's frame loop.
pub fn take_scan_result() -> Option<String> {
    match SCAN_RESULT.lock() {
        Ok(mut slot) => slot.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    }
}

/// Park an attendance link that arrived through a VIEW intent / custom URL scheme
/// (system camera, browser, or another app) in the same take-once slot as the
/// in-app scanner. The caller validates it with [`parse_attendance_qr`] first.
#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn accept_external_scan(text: &str) {
    store_scan_result(text);
}

/// Drop any pending scan text (on launch, or when a flow is abandoned).
pub fn clear_scan_result() {
    match SCAN_RESULT.lock() {
        Ok(mut slot) => *slot = None,
        Err(poisoned) => *poisoned.into_inner() = None,
    }
}

/// Park a mobile camera result or a validated external attendance link.
#[cfg(any(target_os = "android", target_os = "ios"))]
fn store_scan_result(text: &str) {
    if text.trim().is_empty() {
        return;
    }
    let text = text.to_owned();
    match SCAN_RESULT.lock() {
        Ok(mut slot) => {
            if slot.is_none() {
                *slot = Some(text);
            }
        }
        Err(poisoned) => {
            let mut slot = poisoned.into_inner();
            if slot.is_none() {
                *slot = Some(text);
            }
        }
    }
}

/// Why a scanned text is not a usable attendance link. The message is safe to
/// show to the user: it never echoes the scanned text or token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanParseError {
    /// Different scheme/host/path: an unrelated QR code.
    NotAttendanceLink,
    /// The accepted link shape, but no `Token` query parameter.
    MissingToken,
    /// `Token` was present but empty, malformed, or not valid UTF-8.
    InvalidToken,
}

impl ScanParseError {
    pub fn message(self) -> &'static str {
        match self {
            Self::NotAttendanceLink => "That QR code is not an NPGo attendance link.",
            Self::MissingToken => "The attendance QR code has no token.",
            Self::InvalidToken => "The attendance QR token is malformed.",
        }
    }
}

/// Extract the attendance token from a scanned QR text.
///
/// Accepted forms (exact path, scheme and host rules):
/// - `sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token=...`
/// - `https://osapps.np.edu.sg/NPGo/AttendanceRedirect_Login?Token=...`
///
/// The token is percent-decoded exactly once. `+` is a literal plus, not a
/// space: the shipped link is not form-encoded.
pub fn parse_attendance_qr(raw: &str) -> Result<String, ScanParseError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ScanParseError::NotAttendanceLink);
    }
    let url = url::Url::parse(raw).map_err(|_| ScanParseError::NotAttendanceLink)?;
    // Credentials in a scanner result are never legitimate.
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ScanParseError::NotAttendanceLink);
    }
    let host = url.host_str().unwrap_or_default();
    let accepted = match url.scheme() {
        ATTENDANCE_SCHEME => {
            host.eq_ignore_ascii_case(ATTENDANCE_HOST) && url.path() == ATTENDANCE_PATH
        }
        "https" => {
            host.eq_ignore_ascii_case(ATTENDANCE_WEB_HOST) && url.path() == ATTENDANCE_WEB_PATH
        }
        _ => false,
    };
    if !accepted {
        return Err(ScanParseError::NotAttendanceLink);
    }

    let query = url.query().ok_or(ScanParseError::MissingToken)?;
    let raw_token = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(key, value)| (key == "Token").then_some(value))
        .ok_or(ScanParseError::MissingToken)?;
    if !valid_percent_encoding(raw_token) {
        return Err(ScanParseError::InvalidToken);
    }
    let token = percent_encoding::percent_decode_str(raw_token)
        .decode_utf8()
        .map_err(|_| ScanParseError::InvalidToken)?
        .into_owned();
    validate_token(&token)?;
    Ok(token)
}

/// Accept non-empty UTF-8 text up to `MAX_TOKEN_LEN` bytes, without whitespace
/// or control characters.
fn validate_token(token: &str) -> Result<(), ScanParseError> {
    if token.is_empty() || token.len() > MAX_TOKEN_LEN {
        return Err(ScanParseError::InvalidToken);
    }
    if token
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(ScanParseError::InvalidToken);
    }
    Ok(())
}

/// Strict `%XX` check. `percent_decode_str` leaves invalid escapes untouched,
/// so a stray `%` would silently become part of the token otherwise.
fn valid_percent_encoding(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
            {
                return false;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    true
}

/// Decode one greyscale frame. `luma` is row-major 8-bit luminance.
///
/// Returns the decoded QR text, or `None` when the frame holds no readable code
/// (the common case for preview frames). The class QR is a dense 81x81-module
/// code; the ZXing grid detector still reads it at the 2-3 px per module of a
/// classroom-distance 1080p frame.
pub fn decode_luma(width: usize, height: usize, luma: &[u8]) -> Option<String> {
    decode_luma_with_options(width, height, luma, ScanOptions::default())
}

/// Decode one greyscale frame with explicit experimental speedup options.
pub fn decode_luma_with_options(
    width: usize,
    height: usize,
    luma: &[u8],
    options: ScanOptions,
) -> Option<String> {
    let pixels = width.checked_mul(height)?;
    if width == 0 || height == 0 || luma.len() < pixels {
        return None;
    }
    let whole = FrameRegion {
        left: 0,
        top: 0,
        width,
        height,
    };
    if options.decode_speedup {
        if let Some(text) =
            scan_region_global_histogram(&luma[..pixels], width, height, width, whole)
        {
            return Some(text);
        }
    }
    scan_frame(&luma[..pixels], width, height, width, whole, true).text
}

/// Where a QR code sits in a frame whose finder patterns were found but whose
/// modules could not be read (usually too small, blurred or still focusing).
/// Coordinates are frame pixels; the camera uses this to zoom toward the code.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CodeLocation {
    pub center_x: f32,
    pub center_y: f32,
    /// Approximate side of the symbol, quiet zone excluded.
    pub side: f32,
    /// Approximate module pitch.
    pub module: f32,
}

/// Outcome of one live camera frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameScan {
    pub text: Option<String>,
    /// Set only when nothing decoded but a finder-pattern triple was found.
    pub location: Option<CodeLocation>,
}

/// Region of interest inside a frame, in frame pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRegion {
    pub left: usize,
    pub top: usize,
    pub width: usize,
    pub height: usize,
}

/// Decode one live camera frame, reading only `roi`.
///
/// `luma` is a Y plane whose rows are `row_stride` bytes apart (the camera
/// pads rows; the last row may be short). Only the ROI is binarized, once,
/// and every pass reuses that matrix. The fast pass scans for finder
/// patterns at ZXing's normal row step; `thorough` adds the every-third-row
/// search and the legacy ZXing detector, which the caller runs only on some
/// frames so a held code is retried without making every frame slow.
pub fn scan_frame(
    luma: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
    roi: FrameRegion,
    thorough: bool,
) -> FrameScan {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        scan_frame_inner(luma, width, height, row_stride, roi, thorough)
    }))
    .unwrap_or_default()
}

fn scan_frame_inner(
    luma: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
    roi: FrameRegion,
    thorough: bool,
) -> FrameScan {
    let primary = scan_region(luma, width, height, row_stride, roi, thorough);
    if primary.text.is_some() {
        return primary;
    }
    let mut location = primary.location;

    // Preserve the host/legacy path: both views are read from one frame, and
    // the primary location wins when both views find a code.
    let secondary = scan_magnified_view(luma, width, height, row_stride, roi, thorough);
    if secondary.text.is_some() {
        return secondary;
    }
    if location.is_none() {
        location = secondary.location;
    }
    FrameScan {
        text: None,
        location,
    }
}

/// Decode one of the two live-camera views, alternating callers supplying the
/// other view on the next frame. Unlike [`scan_frame`], this never scans both
/// fixed views. A located but unreadable code gets one bounded, targeted crop
/// decode before its geometry is returned to the camera's auto-zoom.
#[allow(clippy::too_many_arguments)]
pub fn scan_frame_view(
    luma: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
    roi: FrameRegion,
    thorough: bool,
    magnified: bool,
) -> FrameScan {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut scan = if magnified {
            scan_magnified_view(luma, width, height, row_stride, roi, thorough)
        } else {
            scan_region(luma, width, height, row_stride, roi, thorough)
        };
        if scan.text.is_none() {
            if let Some(location) = scan.location {
                scan.text = decode_located(luma, width, height, row_stride, location);
                if scan.text.is_some() {
                    scan.location = None;
                }
            }
        }
        scan
    }))
    .unwrap_or_default()
}

/// The fixed 1.5x central view, with any located geometry mapped back to the
/// original frame. The magnified pixels give the decoder the same geometry a
/// 1.5x digital camera zoom would produce, not merely fewer pixels.
fn scan_magnified_view(
    luma: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
    roi: FrameRegion,
    thorough: bool,
) -> FrameScan {
    let Some(magnified) = magnify_roi(luma, width, height, row_stride, roi, SECONDARY_ZOOM) else {
        return FrameScan::default();
    };
    let whole = FrameRegion {
        left: 0,
        top: 0,
        width: magnified.width,
        height: magnified.height,
    };
    let mut scan = scan_region(
        &magnified.luma,
        magnified.width,
        magnified.height,
        magnified.width,
        whole,
        thorough,
    );
    scan.location = scan.location.map(|found| CodeLocation {
        center_x: found.center_x / SECONDARY_ZOOM + magnified.left,
        center_y: found.center_y / SECONDARY_ZOOM + magnified.top,
        side: found.side / SECONDARY_ZOOM,
        module: found.module / SECONDARY_ZOOM,
    });
    scan
}

/// Second decode scale, relative to the primary region of interest.
const SECONDARY_ZOOM: f32 = 1.5;
/// Module pitch used by a targeted decode, before its output-size cap.
const TARGET_MODULE_PX: f32 = 4.0;
/// Maximum side of a targeted decode's magnified square.
const TARGET_MAX_SIDE: usize = 640;

/// Magnify and decode only a located symbol, its four-module quiet zone, and
/// a small skew margin. The caller has already searched the full current view.
fn decode_located(
    luma: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
    location: CodeLocation,
) -> Option<String> {
    if width == 0
        || height == 0
        || !location.center_x.is_finite()
        || !location.center_y.is_finite()
        || !location.side.is_finite()
        || !location.module.is_finite()
        || location.center_x < 0.0
        || location.center_y < 0.0
        || location.center_x >= width as f32
        || location.center_y >= height as f32
        || location.side <= 0.0
        || location.module <= 0.0
    {
        return None;
    }

    let centre_x = f64::from(location.center_x);
    let centre_y = f64::from(location.center_y);
    let side = f64::from(location.side);
    let module = f64::from(location.module);
    let requested = (side + 8.0 * module) * 1.15;
    if !requested.is_finite() || requested < side {
        return None;
    }
    let square = (requested.min(width.min(height) as f64).ceil() as usize).min(width.min(height));
    if square == 0 || (square as f64) < side {
        return None;
    }
    let max_left = width - square;
    let max_top = height - square;
    let left = (centre_x - square as f64 / 2.0)
        .round()
        .clamp(0.0, max_left as f64) as usize;
    let top = (centre_y - square as f64 / 2.0)
        .round()
        .clamp(0.0, max_top as f64) as usize;
    let half = side / 2.0;
    if centre_x - half < left as f64
        || centre_x + half > (left + square) as f64
        || centre_y - half < top as f64
        || centre_y + half > (top + square) as f64
    {
        return None;
    }

    let mut zoom = (f64::from(TARGET_MODULE_PX) / module).clamp(1.25, 3.0);
    let mut output = (square as f64 * zoom).round().max(1.0) as usize;
    if output > TARGET_MAX_SIDE {
        output = TARGET_MAX_SIDE;
        zoom = output as f64 / square as f64;
    }
    if !zoom.is_finite() || zoom <= 0.0 {
        return None;
    }
    let crop = FrameRegion {
        left,
        top,
        width: square,
        height: square,
    };
    let magnified = magnify_region(luma, width, height, row_stride, crop, output, output)?;
    scan_region(
        &magnified.luma,
        magnified.width,
        magnified.height,
        magnified.width,
        FrameRegion {
            left: 0,
            top: 0,
            width: magnified.width,
            height: magnified.height,
        },
        false,
    )
    .text
}

/// A crop of a frame, magnified to the requested output, plus the
/// original-frame position of its top-left corner.
struct MagnifiedRoi {
    luma: Vec<u8>,
    width: usize,
    height: usize,
    left: f32,
    top: f32,
}

/// Nearest-neighbour magnify a centred crop of `roi` by `zoom` (1.5 = the
/// central two thirds). Keeps module edges crisp, which the ZXing finder
/// sampler prefers over smoothing. Returns `None` for a region that does not
/// fit the plane.
fn magnify_roi(
    luma: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
    roi: FrameRegion,
    zoom: f32,
) -> Option<MagnifiedRoi> {
    if width == 0
        || height == 0
        || row_stride < width
        || roi.width == 0
        || roi.height == 0
        || !zoom.is_finite()
        || zoom <= 1.0
    {
        return None;
    }
    let rows = (luma.len() / row_stride).min(height);
    let right = roi.left.saturating_add(roi.width);
    if right > width || roi.top >= rows {
        return None;
    }
    let roi_height = roi.height.min(rows - roi.top);
    let crop_width = ((roi.width as f32) / zoom).round().max(1.0) as usize;
    let crop_height = ((roi_height as f32) / zoom).round().max(1.0) as usize;
    let crop_left = roi.left + (roi.width - crop_width) / 2;
    let crop_top = roi.top + (roi_height - crop_height) / 2;
    let out_width = ((crop_width as f32) * zoom).round().max(1.0) as usize;
    let out_height = ((crop_height as f32) * zoom).round().max(1.0) as usize;
    magnify_region(
        luma,
        width,
        height,
        row_stride,
        FrameRegion {
            left: crop_left,
            top: crop_top,
            width: crop_width,
            height: crop_height,
        },
        out_width,
        out_height,
    )
}

/// Shared nearest-neighbour sampler for the fixed and targeted crops.
fn magnify_region(
    luma: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
    crop: FrameRegion,
    out_width: usize,
    out_height: usize,
) -> Option<MagnifiedRoi> {
    if width == 0
        || height == 0
        || row_stride < width
        || crop.width == 0
        || crop.height == 0
        || out_width == 0
        || out_height == 0
    {
        return None;
    }
    let rows = (luma.len() / row_stride).min(height);
    if crop.left.saturating_add(crop.width) > width || crop.top.saturating_add(crop.height) > rows {
        return None;
    }
    let xs: Vec<usize> = (0..out_width).map(|x| x * crop.width / out_width).collect();
    let mut out = vec![0u8; out_width.checked_mul(out_height)?];
    for y in 0..out_height {
        let source_y = crop.top + y * crop.height / out_height;
        let source = &luma[source_y * row_stride + crop.left..];
        let row = &mut out[y * out_width..(y + 1) * out_width];
        for (x, source_x) in xs.iter().enumerate() {
            row[x] = source[*source_x];
        }
    }
    Some(MagnifiedRoi {
        luma: out,
        width: out_width,
        height: out_height,
        left: crop.left as f32,
        top: crop.top as f32,
    })
}

/// Decode one region of a Y plane, returning frame-coordinate geometry.
fn scan_region(
    luma: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
    roi: FrameRegion,
    thorough: bool,
) -> FrameScan {
    use rxing::common::HybridBinarizer;
    use rxing::{BinaryBitmap, Luma8Source, LuminanceSource};

    if width == 0 || height == 0 || row_stride < width || roi.width == 0 || roi.height == 0 {
        return FrameScan::default();
    }
    // The source wants whole rows; a short final row is simply left out.
    let rows = (luma.len() / row_stride).min(height);
    let right = roi.left.saturating_add(roi.width);
    if right > width || roi.top >= rows {
        return FrameScan::default();
    }
    let roi_height = roi.height.min(rows - roi.top);
    let (Ok(stride), Ok(rows_u32)) = (u32::try_from(row_stride), u32::try_from(rows)) else {
        return FrameScan::default();
    };
    let Ok(source) = Luma8Source::new_with_slice(&luma[..row_stride * rows], stride, rows_u32)
    else {
        return FrameScan::default();
    };
    let Ok(source) = source.crop(roi.left, roi.top, roi.width, roi_height) else {
        return FrameScan::default();
    };
    let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(source));

    let (text, mut location) = locate_and_decode(bitmap.get_black_matrix(), false);
    if text.is_some() {
        return FrameScan {
            text,
            location: None,
        };
    }
    if thorough {
        let (text, harder) = locate_and_decode(bitmap.get_black_matrix(), true);
        if text.is_some() {
            return FrameScan {
                text,
                location: None,
            };
        }
        location = location.or(harder);
        let hints = rxing::DecodeHints {
            TryHarder: Some(true),
            PossibleFormats: Some(std::collections::HashSet::from([
                rxing::BarcodeFormat::QR_CODE,
            ])),
            ..Default::default()
        };
        let mut legacy = rxing::qrcode::QRCodeReader::new();
        if let Ok(result) = rxing::Reader::decode_with_hints(&mut legacy, &mut bitmap, &hints) {
            return FrameScan {
                text: Some(result.getText().to_owned()),
                location: None,
            };
        }
    }
    FrameScan {
        text: None,
        location: location.map(|found| CodeLocation {
            center_x: found.center_x + roi.left as f32,
            center_y: found.center_y + roi.top as f32,
            ..found
        }),
    }
}

/// ZXing-cpp QR pipeline (finder patterns, sampling, decoding) on a binarized
/// ROI. Returns the text of the first set that decodes, else the geometry of
/// the most plausible finder-pattern set in ROI coordinates.
fn locate_and_decode(
    matrix: &rxing::common::BitMatrix,
    try_harder: bool,
) -> (Option<String>, Option<CodeLocation>) {
    use rxing::common::DetectorRXingResult;
    use rxing::qrcode::cpp_port::decoder::Decode;
    use rxing::qrcode::cpp_port::detector::{
        FindFinderPatterns, GenerateFinderPatternSets, SampleQR,
    };

    let mut patterns = FindFinderPatterns(matrix, try_harder, 0);
    let sets = GenerateFinderPatternSets(&mut patterns);
    let mut location = None;
    for set in &sets {
        if let Ok(detected) = SampleQR(matrix, set) {
            if let Ok(decoded) = Decode(detected.getBits()) {
                if decoded.isValid() {
                    return (Some(decoded.text()), None);
                }
            }
        }
        if location.is_none() {
            let (tl, tr, bl) = (set.tl, set.tr, set.bl);
            let top = tl.p.distance(tr.p);
            let left = tl.p.distance(bl.p);
            let pattern = (tl.size + tr.size + bl.size) as f32 / 3.0;
            // Finder centres sit 3.5 modules in from each edge, and a finder
            // pattern is 7 modules wide, so one pattern width spans that gap.
            location = Some(CodeLocation {
                center_x: (tr.p.x + bl.p.x) / 2.0,
                center_y: (tr.p.y + bl.p.y) / 2.0,
                side: top.max(left) + pattern,
                module: pattern / 7.0,
            });
        }
    }
    (None, location)
}

/// Fast full-frame pass using `GlobalHistogramBinarizer` + `cpp_port` QR
/// pipeline. Useful for high-contrast screens/projectors before `HybridBinarizer`.
fn scan_region_global_histogram(
    luma: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
    roi: FrameRegion,
) -> Option<String> {
    use rxing::common::GlobalHistogramBinarizer;
    use rxing::{BinaryBitmap, Luma8Source, LuminanceSource};

    if width == 0 || height == 0 || row_stride < width || roi.width == 0 || roi.height == 0 {
        return None;
    }
    let rows = (luma.len() / row_stride).min(height);
    let right = roi.left.saturating_add(roi.width);
    if right > width || roi.top >= rows {
        return None;
    }
    let roi_height = roi.height.min(rows - roi.top);
    let (Ok(stride), Ok(rows_u32)) = (u32::try_from(row_stride), u32::try_from(rows)) else {
        return None;
    };
    let source = Luma8Source::new_with_slice(&luma[..row_stride * rows], stride, rows_u32).ok()?;
    let source = source.crop(roi.left, roi.top, roi.width, roi_height).ok()?;
    let bitmap = BinaryBitmap::new(GlobalHistogramBinarizer::new(source));
    locate_and_decode(bitmap.get_black_matrix(), false).0
}

/// Java component that hosts the camera preview. The manifest declares it
/// (not exported, no intent filters) and [`start_scan`] starts it explicitly.
pub const SCAN_ACTIVITY_CLASS: &str = "com.apprewrite.npgo.QrScanActivity";

/// `Intent.FLAG_ACTIVITY_NEW_TASK` (`0x1000_0000`).
///
/// `android-activity` publishes the **Application** object in `ndk_context`
/// (see its `init`), not the Activity. `Context.startActivity` from a
/// non-Activity context without this flag throws
/// `AndroidRuntimeException: Calling startActivity() from outside of an Activity
/// context requires the FLAG_ACTIVITY_NEW_TASK flag`: the scanner never opens
/// and no permission prompt appears. The explicit same-package component lands
/// in the app's existing task, so the flag changes nothing else.
pub const SCAN_LAUNCH_FLAGS: i32 = 0x1000_0000;

/// Launch the camera scanner. Android only; desktop reports the limitation
/// instead of opening a second, fake token path.
///
/// `enhanced` enables the on-device neural locator inside the activity.
#[cfg(target_os = "android")]
pub fn start_scan(options: ScanOptions) -> Result<(), String> {
    use jni::JValue;
    use jni::jni_sig;
    use jni::jni_str;
    use jni::objects::{JObject, JString};
    use jni::sys::jobject;

    SPEEDUP_CAM.store(options.speedup_cam, Ordering::Relaxed);
    DECODE_SPEEDUP.store(options.decode_speedup, Ordering::Relaxed);
    clear_scan_result();
    let context = ndk_context::android_context();
    // SAFETY: android-activity publishes the running VM and a process-wide
    // Application global reference in ndk_context before android_main starts.
    let vm = unsafe { jni::JavaVM::from_raw(context.vm().cast()) };
    vm.attach_current_thread(|env| -> std::result::Result<(), ScanLaunchError> {
        let app = unsafe { JObject::from_raw(env, context.context() as jobject) };
        let package = env
            .call_method(
                &app,
                jni_str!("getPackageName"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        // SAFETY: `getPackageName` is declared to return java.lang.String.
        let package = unsafe { JString::from_raw(env, package.into_raw().cast()) };
        let class_name = env.new_string(SCAN_ACTIVITY_CLASS)?;
        let intent_class = env.find_class(jni_str!("android/content/Intent"))?;
        let intent = env.new_object(intent_class, jni_sig!("()V"), &[])?;
        env.call_method(
            &intent,
            jni_str!("setClassName"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::from(&package), JValue::from(&class_name)],
        )?;
        env.call_method(
            &intent,
            jni_str!("addFlags"),
            jni_sig!("(I)Landroid/content/Intent;"),
            &[JValue::Int(SCAN_LAUNCH_FLAGS)],
        )?;
        // The activity cannot read the Rust settings file, so the switch choices
        // travel as intent extras.
        let extra = env.new_string(SCAN_ENHANCED_EXTRA)?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Z)Landroid/content/Intent;"),
            &[
                JValue::from(&extra),
                JValue::Bool(options.enhanced_detection),
            ],
        )?;
        let speedup_extra = env.new_string("speedup_cam")?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Z)Landroid/content/Intent;"),
            &[
                JValue::from(&speedup_extra),
                JValue::Bool(options.speedup_cam),
            ],
        )?;
        SPEEDUP_CAM.store(options.speedup_cam, Ordering::Relaxed);
        DECODE_SPEEDUP.store(options.decode_speedup, Ordering::Relaxed);
        match env.call_method(
            &app,
            jni_str!("startActivity"),
            jni_sig!("(Landroid/content/Intent;)V"),
            &[JValue::from(&intent)],
        ) {
            Ok(_) => Ok(()),
            Err(jni::errors::Error::JavaException) => {
                // Take the throwable out, clear the pending exception so it
                // cannot reach Java on return, and keep its text for the UI.
                let throwable = env.exception_occurred();
                env.exception_clear();
                let detail = match throwable {
                    Some(throwable) => {
                        throwable_detail(env, &throwable).unwrap_or_else(|| "unknown".to_owned())
                    }
                    None => "unknown".to_owned(),
                };
                Err(ScanLaunchError::JavaException(detail))
            }
            Err(err) => Err(ScanLaunchError::Jni(err)),
        }
    })
    .map_err(|err| format!("open QR scanner: {err}"))
}

/// A scanner launch failure. Mirrors the `OpenError` shape in `platform::android`
/// so the JNI boundary can satisfy `E: From<jni::errors::Error>`.
#[cfg(target_os = "android")]
#[derive(Debug)]
enum ScanLaunchError {
    Jni(jni::errors::Error),
    /// `startActivity` threw; the exception is already cleared from the frame.
    JavaException(String),
}

#[cfg(target_os = "android")]
impl From<jni::errors::Error> for ScanLaunchError {
    fn from(err: jni::errors::Error) -> Self {
        Self::Jni(err)
    }
}

#[cfg(target_os = "android")]
impl std::fmt::Display for ScanLaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Jni(err) => write!(f, "{err}"),
            Self::JavaException(detail) => write!(f, "startActivity failed: {detail}"),
        }
    }
}

/// `Throwable` class name plus message, truncated. Bounded so a noisy message
/// cannot flood the notice line; never echoed into a log.
#[cfg(target_os = "android")]
const MAX_EXCEPTION_DETAIL: usize = 200;

/// Read the exception text from an already-cleared throwable. `None` when the
/// class, its name, or the text cannot be read; the caller substitutes
/// "unknown" so every failure still reports a reason.
#[cfg(target_os = "android")]
fn throwable_detail(
    env: &mut jni::Env<'_>,
    throwable: &jni::objects::JThrowable<'_>,
) -> Option<String> {
    use jni::jni_sig;
    use jni::jni_str;
    use jni::objects::JString;

    let class = env.get_object_class(throwable).ok()?;
    let name = env
        .call_method(
            &class,
            jni_str!("getName"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )
        .ok()?
        .l()
        .ok()?;
    if name.is_null() {
        return None;
    }
    // SAFETY: `getName` is declared to return java.lang.String; the local ref
    // is consumed once here and not reused.
    let name = unsafe { JString::from_raw(env, name.into_raw().cast()) };
    let name = name.try_to_string(env).ok()?;
    let message = env
        .call_method(
            throwable,
            jni_str!("getMessage"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )
        .ok()
        .and_then(|value| value.l().ok());
    match message {
        Some(message) if !message.is_null() => {
            let text = unsafe { JString::from_raw(env, message.into_raw().cast()) };
            let message = text.try_to_string(env).ok()?;
            Some(format!(
                "{}: {}",
                truncate_detail(name),
                truncate_detail(message)
            ))
        }
        _ => Some(truncate_detail(name)),
    }
}

/// Bound a framework exception string on whole characters.
#[cfg(target_os = "android")]
fn truncate_detail(text: String) -> String {
    if text.chars().count() <= MAX_EXCEPTION_DETAIL {
        return text;
    }
    let mut text: String = text.chars().take(MAX_EXCEPTION_DETAIL).collect();
    text.push('…');
    text
}

#[cfg(target_os = "ios")]
pub fn start_scan(options: ScanOptions) -> Result<(), String> {
    crate::ios::start_scan(options)
}

#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub fn start_scan(_options: ScanOptions) -> Result<(), String> {
    Err("Camera scanning is only available on mobile.".to_owned())
}

/// Slots of the `float[]` that [`Java_com_apprewrite_npgo_QrScanActivity_nativeScanFrame`]
/// fills: found flag (0/1), centre x, centre y, symbol side, module pitch.
pub const LOCATION_SLOTS: usize = 5;

/// Intent extra that enables the on-device neural locator inside the scanner.
pub const SCAN_ENHANCED_EXTRA: &str = "com.apprewrite.npgo.EXTRA_QR_ENHANCED";

/// Lazily built neural locator. Model load and tract plan building cost far
/// more than a frame, so one instance lives for the process.
#[cfg(any(target_os = "android", target_os = "ios"))]
static NEURAL_DETECTOR: std::sync::OnceLock<Option<apprewrite_qr_detect::WeChatDetector>> =
    std::sync::OnceLock::new();

/// Ask the neural detector where a code is when the classical scan found
/// neither text nor finder geometry. The detector reads only `roi`, so a
/// located code is always inside the region the decoder is watching.
#[cfg(any(target_os = "android", target_os = "ios"))]
fn neural_location(
    luma: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
    roi: FrameRegion,
) -> Option<CodeLocation> {
    use apprewrite_qr_detect::{LumaFrame, QrDetector};

    if roi.width == 0 || roi.height == 0 {
        return None;
    }
    let right = roi.left.checked_add(roi.width)?;
    let bottom = roi.top.checked_add(roi.height)?;
    if right > width || bottom > height || row_stride < width {
        return None;
    }
    let start = roi.top.checked_mul(row_stride)?.checked_add(roi.left)?;
    let view = LumaFrame::new(luma.get(start..)?, roi.width, roi.height, row_stride)?;

    let detector = NEURAL_DETECTOR.get_or_init(|| {
        // A missing model is a degraded scanner, not a crash: the classic path
        // keeps working and the switch simply has no extra effect.
        apprewrite_qr_detect::WeChatDetector::new().ok()
    });
    let detection = detector.as_ref()?.detect(view)?;
    location_from_box(detection.bounds, roi.left, roi.top)
}

/// Convert a detector box inside a region to frame-wide scanner geometry.
///
/// The module pitch is left at `0.0` because a detector box does not carry
/// one. The camera considers a zoom-in for this pitch, subject to its usual
/// framing and zoom limits.
#[cfg_attr(all(not(target_os = "android"), not(target_os = "ios")), allow(dead_code))]
fn location_from_box(
    bounds: apprewrite_qr_detect::QrBox,
    left: usize,
    top: usize,
) -> Option<CodeLocation> {
    let side = bounds.side();
    if side == 0 {
        return None;
    }
    let (center_x, center_y) = bounds.center();
    Some(CodeLocation {
        center_x: center_x + left as f32,
        center_y: center_y + top as f32,
        side: side as f32,
        module: 0.0,
    })
}

/// Live-frame decode straight from the camera's direct Y-plane buffer (no
/// Java-side copy). Decoded text is parked in the take-once slot and returned;
/// otherwise null. On a valid scan, `location` receives classical or neural
/// geometry (or a zero found flag) when the output array has room.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_apprewrite_npgo_QrScanActivity_nativeScanFrame<'caller>(
    mut env: jni::EnvUnowned<'caller>,
    _class: jni::objects::JClass<'caller>,
    plane: jni::objects::JByteBuffer<'caller>,
    width: jni::sys::jint,
    height: jni::sys::jint,
    row_stride: jni::sys::jint,
    roi_left: jni::sys::jint,
    roi_top: jni::sys::jint,
    roi_width: jni::sys::jint,
    roi_height: jni::sys::jint,
    thorough: jni::sys::jboolean,
    magnified: jni::sys::jboolean,
    enhanced: jni::sys::jboolean,
    location: jni::objects::JFloatArray<'caller>,
) -> jni::sys::jstring {
    env.with_env(|env| -> jni::errors::Result<jni::sys::jstring> {
        let size = |value: jni::sys::jint| usize::try_from(value).unwrap_or(0);
        let address = env.get_direct_buffer_address(&plane)?;
        let capacity = env.get_direct_buffer_capacity(&plane)?;
        if address.is_null() || capacity == 0 {
            return Ok(std::ptr::null_mut());
        }
        // SAFETY: the Java caller keeps the camera Image (which owns this
        // direct buffer) open for the whole call and never writes to it.
        let luma = unsafe { std::slice::from_raw_parts(address.cast_const(), capacity) };
        let roi = FrameRegion {
            left: size(roi_left),
            top: size(roi_top),
            width: size(roi_width),
            height: size(roi_height),
        };
        if DECODE_SPEEDUP.load(Ordering::Relaxed) {
            if let Some(text) =
                scan_region_global_histogram(luma, size(width), size(height), size(row_stride), roi)
            {
                store_scan_result(&text);
                let text = env.new_string(&text)?;
                return Ok(text.into_raw());
            }
        }
        let mut scan = scan_frame_view(
            luma,
            size(width),
            size(height),
            size(row_stride),
            roi,
            thorough,
            magnified,
        );
        // Use the neural locator only for geometry, and only when the classical
        // pass returned neither readable text nor finder geometry.
        if enhanced && scan.text.is_none() && scan.location.is_none() {
            scan.location = neural_location(luma, size(width), size(height), size(row_stride), roi);
        }
        if !location.is_null() && location.len(env)? >= LOCATION_SLOTS {
            let slots = match scan.location {
                Some(found) => [
                    1.0,
                    found.center_x,
                    found.center_y,
                    found.side,
                    found.module,
                ],
                None => [0.0; LOCATION_SLOTS],
            };
            location.set_region(env, 0, &slots)?;
        }
        let Some(text) = scan.text else {
            return Ok(std::ptr::null_mut());
        };
        store_scan_result(&text);
        let text = env.new_string(&text)?;
        Ok(text.into_raw())
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn npgo_ios_scan_frame(
    luma_ptr: *const u8,
    luma_len: usize,
    width: i32,
    height: i32,
    row_stride: i32,
    roi_left: i32,
    roi_top: i32,
    roi_width: i32,
    roi_height: i32,
    thorough: bool,
    magnified: bool,
    enhanced: bool,
    out_location: *mut f32,
    out_location_len: usize,
) -> *mut std::ffi::c_char {
    if luma_ptr.is_null() || luma_len == 0 {
        return std::ptr::null_mut();
    }
    let size = |v: i32| usize::try_from(v).unwrap_or(0);
    let luma = unsafe { std::slice::from_raw_parts(luma_ptr, luma_len) };
    let roi = FrameRegion {
        left: size(roi_left),
        top: size(roi_top),
        width: size(roi_width),
        height: size(roi_height),
    };
    if DECODE_SPEEDUP.load(Ordering::Relaxed) {
        if let Some(text) =
            scan_region_global_histogram(luma, size(width), size(height), size(row_stride), roi)
        {
            store_scan_result(&text);
            if let Ok(cstr) = std::ffi::CString::new(text) {
                return cstr.into_raw();
            }
            return std::ptr::null_mut();
        }
    }
    let mut scan = scan_frame_view(
        luma,
        size(width),
        size(height),
        size(row_stride),
        roi,
        thorough,
        magnified,
    );
    if enhanced && scan.text.is_none() && scan.location.is_none() {
        scan.location = neural_location(luma, size(width), size(height), size(row_stride), roi);
    }
    if !out_location.is_null() && out_location_len >= LOCATION_SLOTS {
        let slots = match scan.location {
            Some(found) => [
                1.0,
                found.center_x,
                found.center_y,
                found.side,
                found.module,
            ],
            None => [0.0; LOCATION_SLOTS],
        };
        let out = unsafe { std::slice::from_raw_parts_mut(out_location, LOCATION_SLOTS) };
        out.copy_from_slice(&slots);
    }
    let Some(text) = scan.text else {
        return std::ptr::null_mut();
    };
    store_scan_result(&text);
    match std::ffi::CString::new(text) {
        Ok(cstr) => cstr.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_free_rust_string(ptr: *mut std::ffi::c_char) {
    if !ptr.is_null() {
        unsafe {
            drop(std::ffi::CString::from_raw(ptr));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apprewrite_qr_detect::QrBox;

    // A percent-clean synthetic token: `+` stays a literal plus and the
    // percent-decoding rules are covered by the parser tests below, so this
    // round trip stays about QR decode fidelity.
    const SYNTHETIC_TOKEN: &str = "syn-1a2b3c-theme+plus";

    fn deep_link(token: &str) -> String {
        format!("{ATTENDANCE_SCHEME}://{ATTENDANCE_HOST}{ATTENDANCE_PATH}?Token={token}")
    }

    #[test]
    fn custom_scheme_link_is_accepted() {
        assert_eq!(parse_attendance_qr(&deep_link("abc123")).unwrap(), "abc123");
        // The host comparison follows URL host case rules.
        assert_eq!(
            parse_attendance_qr("sg.edu.np.npgo://npgo/AttendanceRedirect_Login?Token=abc")
                .unwrap(),
            "abc"
        );
        // Surrounding whitespace from OCR/scan text is harmless.
        assert_eq!(
            parse_attendance_qr(&format!("  {}  ", deep_link("abc"))).unwrap(),
            "abc"
        );
    }

    #[test]
    fn web_link_is_accepted() {
        assert_eq!(
            parse_attendance_qr(
                "https://osapps.np.edu.sg/NPGo/AttendanceRedirect_Login?Token=web-token"
            )
            .unwrap(),
            "web-token"
        );
    }

    #[test]
    fn other_links_are_rejected() {
        for raw in [
            "",
            "hello",
            "https://osapps.np.edu.sg/NPGo/Home?Token=abc",
            "http://osapps.np.edu.sg/NPGo/AttendanceRedirect_Login?Token=abc",
            "https://evil.example/NPGo/AttendanceRedirect_Login?Token=abc",
            "sg.edu.np.npgo://evil/AttendanceRedirect_Login?Token=abc",
            "sg.edu.np.npgo://NPGo/Other?Token=abc",
            "com.apprewrite.npgo://NPGo/AttendanceRedirect_Login?Token=abc",
            "javascript:alert(1)",
            "https://user:pass@osapps.np.edu.sg/NPGo/AttendanceRedirect_Login?Token=abc",
        ] {
            assert_eq!(
                parse_attendance_qr(raw),
                Err(ScanParseError::NotAttendanceLink),
                "unexpectedly accepted {raw:?}"
            );
        }
    }

    #[test]
    fn token_parameter_rules() {
        assert_eq!(
            parse_attendance_qr(
                "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Redirect=3&Token=abc"
            )
            .unwrap(),
            "abc"
        );
        // The first Token wins, and unrelated parameters are ignored.
        assert_eq!(
            parse_attendance_qr(
                "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token=first&Token=second"
            )
            .unwrap(),
            "first"
        );
        for raw in [
            "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login",
            "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Redirect=3",
            "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token",
            "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token=",
            "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token=%20",
            "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token=abc%",
            "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token=abc%2",
            "sg.edu.np.npgo://NPGo/AttendanceRedirect_Login?Token=abc%ZZ",
        ] {
            assert!(
                matches!(
                    parse_attendance_qr(raw),
                    Err(ScanParseError::MissingToken | ScanParseError::InvalidToken)
                ),
                "unexpectedly accepted {raw:?}"
            );
        }
    }

    #[test]
    fn percent_decodes_exactly_once_and_keeps_plus() {
        assert_eq!(
            parse_attendance_qr(&deep_link("a+b%2Bc")).unwrap(),
            "a+b+c",
            "literal + stays a plus, %2B decodes once"
        );
        assert_eq!(
            parse_attendance_qr(&deep_link("a%2Fb")).unwrap(),
            "a/b",
            "escaped separators decode without a second pass"
        );
        assert_eq!(
            parse_attendance_qr(&deep_link("a%20b")),
            Err(ScanParseError::InvalidToken),
            "a decoded space cannot be part of a token"
        );
        assert_eq!(
            parse_attendance_qr(&deep_link("%2520")).unwrap(),
            "%20",
            "a second pass must not happen"
        );
        assert_eq!(
            parse_attendance_qr(&deep_link("caf%C3%A9")).unwrap(),
            "café"
        );
    }

    #[test]
    fn scan_launch_carries_the_new_task_flag() {
        // Device regression (build 875bcfeb): `ndk_context` publishes the
        // Application object, so `startActivity` threw AndroidRuntimeException
        // and the scanner (and the permission prompt) never appeared. Pin both
        // halves of the launch recipe: the manifest-declared component and the
        // flag that makes a non-activity launch context legal. This is a
        // tripwire on the recipe, not a substitute for the on-device check.
        assert_eq!(SCAN_ACTIVITY_CLASS, "com.apprewrite.npgo.QrScanActivity");
        assert_eq!(
            SCAN_LAUNCH_FLAGS & 0x1000_0000,
            0x1000_0000,
            "FLAG_ACTIVITY_NEW_TASK is required from the Application context"
        );
    }

    #[test]
    fn decoder_round_trip_reads_the_expected_link() {
        use qrcode::Color;

        let text = deep_link(SYNTHETIC_TOKEN);
        let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
        let modules = code.width();
        let scale = 8usize;
        let quiet = 4usize;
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
        let decoded = decode_luma(side, side, &luma).expect("QR code must decode");
        assert_eq!(decoded, text);
        assert_eq!(
            parse_attendance_qr(&decoded).unwrap(),
            SYNTHETIC_TOKEN,
            "the decoded link yields the percent-decoded token"
        );
    }

    #[test]
    fn dense_class_qr_decodes_at_camera_resolution() {
        // The live class QR carries a 256-byte base64 token: a 421-character
        // link rendered as an 81x81-module code. At classroom distance a 1080p
        // frame leaves only 2-3 px per module, so pin that floor. rqrr's grid
        // detector found no grid at all for this code on a real photo even at
        // 10 px per module; rxing must keep reading it here.
        let token = "Q".repeat(368);
        let text = deep_link(&token);
        assert_eq!(text.len(), 421);

        let code = qrcode::QrCode::with_version(
            text.as_bytes(),
            qrcode::Version::Normal(16),
            qrcode::EcLevel::M,
        )
        .unwrap();
        let modules = code.width();
        assert_eq!(modules, 81, "the live code is 81 modules wide");

        let scale = 2usize;
        let quiet = 4usize;
        let side = (modules + quiet * 2) * scale;
        let colors = code.to_colors();
        let mut luma = vec![255u8; side * side];
        for y in 0..modules {
            for x in 0..modules {
                if colors[y * modules + x] == qrcode::Color::Dark {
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

        let decoded = decode_luma(side, side, &luma).expect("dense QR code must decode");
        assert_eq!(decoded, text);

        let decoded_speedup_cam = decode_luma_with_options(
            side,
            side,
            &luma,
            ScanOptions {
                speedup_cam: true,
                ..ScanOptions::default()
            },
        )
        .expect("dense QR code must decode with speedup_cam");
        assert_eq!(decoded_speedup_cam, text);

        let decoded_roi = decode_luma_with_options(
            side,
            side,
            &luma,
            ScanOptions {
                speedup_cam: true,
                decode_speedup: true,
                ..ScanOptions::default()
            },
        )
        .expect("dense QR code must decode with decode_speedup");
        assert_eq!(decoded_roi, text);
    }

    #[test]
    fn blank_or_truncated_frames_are_ignored() {
        assert!(decode_luma(4, 4, &[255u8; 16]).is_none());
        assert!(decode_luma(0, 0, &[]).is_none());
        assert!(decode_luma(8, 8, &[255u8; 4]).is_none());
    }

    /// Render `text` at `scale` px/module into a padded, strided camera-like
    /// plane; returns (plane, width, height, stride, symbol origin, symbol side).
    fn camera_plane(
        text: &str,
        scale: usize,
        width: usize,
        height: usize,
        stride: usize,
        origin: (usize, usize),
    ) -> (Vec<u8>, usize) {
        let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
        render_camera_plane(&code, scale, width, height, stride, origin)
    }

    fn render_camera_plane(
        code: &qrcode::QrCode,
        scale: usize,
        width: usize,
        height: usize,
        stride: usize,
        origin: (usize, usize),
    ) -> (Vec<u8>, usize) {
        let modules = code.width();
        let colors = code.to_colors();
        // Short final row, as camera planes have.
        let mut plane = vec![255u8; stride * (height - 1) + width];
        for y in 0..modules {
            for x in 0..modules {
                if colors[y * modules + x] == qrcode::Color::Dark {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let px = origin.0 + x * scale + dx;
                            let py = origin.1 + y * scale + dy;
                            plane[py * stride + px] = 0;
                        }
                    }
                }
            }
        }
        (plane, modules * scale)
    }

    /// A code with intact finder corners but unreadable format/data modules.
    fn located_but_unreadable_plane() -> (Vec<u8>, (usize, usize), usize, usize) {
        let text = deep_link(SYNTHETIC_TOKEN);
        let scale = 6;
        let origin = (200, 120);
        let (mut plane, side) = camera_plane(&text, scale, 640, 480, 640, origin);
        let modules = side / scale;
        for my in 0..modules {
            for mx in 0..modules {
                let corner = (mx < 8 && my < 8)
                    || (mx >= modules - 8 && my < 8)
                    || (mx < 8 && my >= modules - 8);
                if corner {
                    continue;
                }
                let value = if (mx + my) % 2 == 0 { 0 } else { 255 };
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = origin.0 + mx * scale + dx;
                        let y = origin.1 + my * scale + dy;
                        plane[y * 640 + x] = value;
                    }
                }
            }
        }
        (plane, origin, side, scale)
    }

    fn test_roi() -> FrameRegion {
        FrameRegion {
            left: 80,
            top: 0,
            width: 480,
            height: 480,
        }
    }

    #[test]
    fn live_frame_decodes_inside_a_strided_roi() {
        let text = deep_link(SYNTHETIC_TOKEN);
        let (plane, _) = camera_plane(&text, 6, 640, 480, 704, (220, 140));
        let roi = FrameRegion {
            left: 80,
            top: 0,
            width: 480,
            height: 480,
        };
        let scan = scan_frame(&plane, 640, 480, 704, roi, false);
        assert_eq!(scan.text.as_deref(), Some(text.as_str()));
        assert!(scan.location.is_none());
    }

    #[test]
    fn secondary_zoom_magnifies_the_centre_of_the_roi() {
        let plane = vec![255u8; 640 * 480];
        let roi = FrameRegion {
            left: 100,
            top: 50,
            width: 300,
            height: 300,
        };
        let magnified = magnify_roi(&plane, 640, 480, 640, roi, SECONDARY_ZOOM)
            .expect("a valid central crop must magnify");
        assert_eq!(magnified.width, 300);
        assert_eq!(magnified.height, 300);
        assert!((magnified.left - 150.0).abs() < 1.0, "centred in the ROI");
        assert!((magnified.top - 100.0).abs() < 1.0, "centred in the ROI");
    }

    #[test]
    fn secondary_zoom_reads_a_code_at_the_magnified_scale() {
        let text = deep_link(SYNTHETIC_TOKEN);
        let (plane, _) = camera_plane(&text, 4, 640, 480, 640, (220, 140));
        let roi = FrameRegion {
            left: 80,
            top: 0,
            width: 480,
            height: 480,
        };
        let magnified = magnify_roi(&plane, 640, 480, 640, roi, SECONDARY_ZOOM)
            .expect("the code sits inside the central crop");
        let whole = FrameRegion {
            left: 0,
            top: 0,
            width: magnified.width,
            height: magnified.height,
        };
        let scan = scan_region(
            &magnified.luma,
            magnified.width,
            magnified.height,
            magnified.width,
            whole,
            false,
        );
        assert_eq!(scan.text.as_deref(), Some(text.as_str()));
    }

    #[test]
    fn code_outside_the_roi_is_not_read() {
        let text = deep_link(SYNTHETIC_TOKEN);
        let (plane, _) = camera_plane(&text, 4, 640, 480, 640, (8, 8));
        let roi = FrameRegion {
            left: 320,
            top: 0,
            width: 320,
            height: 480,
        };
        assert_eq!(
            scan_frame(&plane, 640, 480, 640, roi, true),
            FrameScan::default()
        );
    }

    #[test]
    fn located_but_unreadable_code_reports_its_geometry() {
        let (plane, origin, side, scale) = located_but_unreadable_plane();
        let scan = scan_frame(&plane, 640, 480, 640, test_roi(), false);
        assert!(scan.text.is_none());
        let found = scan.location.expect("finder patterns must be located");
        let centre = (origin.0 + side / 2) as f32;
        assert!(
            (found.center_x - centre).abs() < scale as f32 * 2.0,
            "{found:?}"
        );
        assert!((found.center_y - (origin.1 + side / 2) as f32).abs() < scale as f32 * 2.0);
        assert!(
            (found.side - side as f32).abs() < side as f32 * 0.15,
            "{found:?}"
        );
        assert!(
            (found.module - scale as f32).abs() < scale as f32 * 0.4,
            "{found:?}"
        );
    }

    #[test]
    fn primary_view_keeps_a_location_when_targeted_decode_fails() {
        let (plane, origin, side, scale) = located_but_unreadable_plane();
        let scan = scan_frame_view(&plane, 640, 480, 640, test_roi(), false, false);
        assert!(scan.text.is_none());
        let found = scan
            .location
            .expect("the targeted pass must not hide the code");
        assert!((found.center_x - (origin.0 + side / 2) as f32).abs() < scale as f32 * 2.0);
        assert!((found.center_y - (origin.1 + side / 2) as f32).abs() < scale as f32 * 2.0);
    }

    #[test]
    fn magnified_view_maps_a_location_back_to_the_frame() {
        let (plane, origin, side, scale) = located_but_unreadable_plane();
        let scan = scan_frame_view(&plane, 640, 480, 640, test_roi(), false, true);
        assert!(scan.text.is_none());
        let found = scan
            .location
            .expect("the magnified view must locate the code");
        assert!(
            (found.center_x - (origin.0 + side / 2) as f32).abs() < scale as f32 * 2.0,
            "{found:?}"
        );
        assert!(
            (found.center_y - (origin.1 + side / 2) as f32).abs() < scale as f32 * 2.0,
            "{found:?}"
        );
        assert!(
            (found.side - side as f32).abs() < side as f32 * 0.15,
            "{found:?}"
        );
        assert!(
            (found.module - scale as f32).abs() < scale as f32 * 0.4,
            "{found:?}"
        );
    }

    #[test]
    fn targeted_decode_reads_a_dense_code_in_a_larger_frame() {
        let token = "Q".repeat(368);
        let text = deep_link(&token);
        let code = qrcode::QrCode::with_version(
            text.as_bytes(),
            qrcode::Version::Normal(16),
            qrcode::EcLevel::M,
        )
        .unwrap();
        let scale = 2;
        let origin = (137, 83);
        let (plane, side) = render_camera_plane(&code, scale, 640, 480, 704, origin);
        assert_eq!(side / scale, 81, "the fixture is the dense 81-module code");
        let location = CodeLocation {
            center_x: (origin.0 + side / 2) as f32,
            center_y: (origin.1 + side / 2) as f32,
            side: side as f32,
            module: scale as f32,
        };
        assert_eq!(
            decode_located(&plane, 640, 480, 704, location).as_deref(),
            Some(text.as_str())
        );
    }

    #[test]
    fn targeted_decode_rejects_invalid_geometry() {
        let plane = vec![255u8; 64 * 64];
        let valid = CodeLocation {
            center_x: 32.0,
            center_y: 32.0,
            side: 20.0,
            module: 2.0,
        };
        let invalid = [
            CodeLocation {
                center_x: 64.0,
                ..valid
            },
            CodeLocation {
                center_y: -1.0,
                ..valid
            },
            CodeLocation { side: 0.0, ..valid },
            CodeLocation {
                module: f32::NAN,
                ..valid
            },
            CodeLocation {
                center_x: f32::INFINITY,
                ..valid
            },
        ];
        for location in invalid {
            assert_eq!(decode_located(&plane, 64, 64, 64, location), None);
        }
    }

    #[test]
    fn malformed_regions_are_rejected() {
        let plane = vec![255u8; 64 * 64];
        let out_of_bounds = FrameRegion {
            left: 40,
            top: 0,
            width: 40,
            height: 64,
        };
        assert_eq!(
            scan_frame(&plane, 64, 64, 64, out_of_bounds, true),
            FrameScan::default()
        );
        let empty = FrameRegion {
            left: 0,
            top: 0,
            width: 0,
            height: 0,
        };
        assert_eq!(
            scan_frame(&plane, 64, 64, 64, empty, true),
            FrameScan::default()
        );
        let whole = FrameRegion {
            left: 0,
            top: 0,
            width: 64,
            height: 64,
        };
        assert_eq!(
            scan_frame(&plane, 64, 64, 32, whole, true),
            FrameScan::default()
        );
    }

    #[test]
    fn detector_box_maps_back_to_frame_geometry() {
        let bounds = QrBox::new(20, 30, 60, 70).unwrap();
        let found = location_from_box(bounds, 100, 200).expect("a sized box");
        assert_eq!(found.center_x, 140.0);
        assert_eq!(found.center_y, 250.0);
        assert_eq!(found.side, 40.0);
        assert_eq!(found.module, 0.0, "detector boxes carry no module pitch");

        let empty = QrBox {
            x1: 10,
            y1: 10,
            x2: 10,
            y2: 10,
        };
        assert!(location_from_box(empty, 0, 0).is_none());
    }
}
