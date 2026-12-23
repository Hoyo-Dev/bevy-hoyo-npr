//! Development-only tooling (`feature = "dev"`).
//!
//! This module is compiled only when the `dev` feature is enabled; the default
//! feature build has zero `bevy-inspector-egui` dependency or code.

pub mod lookdev;

pub use lookdev::*;
