//! Transport-neutral contracts shared by the native UI and application service.
//!
//! This crate owns view models and user-facing errors only. Rendering, storage,
//! platform integration, and live networking stay in their respective crates.

pub mod model;
pub mod view;

mod error;
mod screen;

pub use error::{UiError, UiErrorKind};
pub use screen::Screen;

/// Raw student barcode data owned by the service. Texture decoding is UI-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Barcode {
    pub png: Vec<u8>,
    pub owner: Option<String>,
}

/// User-safe persistence metadata for Settings and Diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageInfo {
    pub path: String,
    pub directory: String,
    pub error: Option<String>,
}

/// Attendance status values needed by presentation logic.
pub const ATTENDANCE_PRESENT: i64 = apprewrite_core::model::ATTENDANCE_PRESENT;
pub const ATTENDANCE_ABSENT: i64 = apprewrite_core::model::ATTENDANCE_ABSENT;
pub const ATTENDANCE_ABSENT_LATE: i64 = apprewrite_core::model::ATTENDANCE_ABSENT_LATE;

/// Static catalogue fact shown by Diagnostics.
pub const MODULE_VERSION_TOKEN: &str = apprewrite_core::catalogue::MODULE_VERSION_TOKEN;
