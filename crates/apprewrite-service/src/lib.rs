//! Native application service: state, live work, persistence, and reminders.
//!
//! UI crates consume this API but do not own its transport or storage details.

pub mod accounts;
pub(crate) mod live;
pub mod mc;
pub(crate) mod notifications;
pub mod state;
pub(crate) mod storage;

pub use state::AppState;
