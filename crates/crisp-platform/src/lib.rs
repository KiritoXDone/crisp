//! Native platform adapters. Pressure notification is process-scoped.
mod pressure;
pub use pressure::watch_pressure;
pub mod hdr;
