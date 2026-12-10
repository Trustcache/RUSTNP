//! QR code detection boundary.
//!
//! The Android camera scanner uses this crate to locate QR codes. It answers:
//!
//! > Where is the QR code in this greyscale camera frame?
//!
//! The WeChat backend may decode internally to rank detections, but this
//! crate returns only geometry and confidence. The scanner supplies the
//! payload for attendance-link parsing and token validation.
//!
//! # Coordinate space
//!
//! [`QrBox`] coordinates are pixels in the **camera analysis frame**, with the
//! origin at the top-left of the luma plane. The frame is whatever the camera
//! delivered (`width`/`height`/`row_stride`), not the preview view and not the
//! display orientation. The caller is responsible for mapping the box onto the
//! screen if it wants to draw it.
//!
//! Valid boxes have `x1 < x2` and `y1 < y2`. The box is half-open, so a box
//! of width `x2 - x1` contains `x1` and excludes `x2`.
//!
//! # Performance contract
//!
//! When enhanced detection is enabled, `detect` runs on the scanner's decode
//! thread only if the classical pass finds neither text nor finder geometry.
//! It honours `row_stride` and never retains the borrowed frame.
//! [`WeChatDetector`] uses the pure-Rust `tract` backend; [`NoopDetector`]
//! is available when no detection is needed.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod bounds;
mod detector;
mod frame;
mod wechat;

pub use bounds::{FrameSize, QrBox};
pub use detector::{Detection, NoopDetector, QrDetector};
pub use frame::LumaFrame;
pub use wechat::WeChatDetector;
