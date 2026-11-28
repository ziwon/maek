//! The monitoring engine behind maek, with no user interface.
//!
//! Collectors produce [`model::Observation`]s for each stream. A
//! [`monitor::Monitor`] records them and uses [`health::classify`] to keep
//! each stream's [`health::Health`] current. Front ends (the TUI, the headless
//! runner) only read the monitor. Nothing here depends on a terminal.

pub mod alert;
pub mod collect;
pub mod health;
pub mod model;
pub mod monitor;
