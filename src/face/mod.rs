//! Facial rendering features (`FACE-*`).
//!
//! This module exposes the frozen [`StencilSupport`] capability probe, rig
//! sync, and [`EyebrowOverlayPlugin`] (`FACE-01`). Remaining face plugins land
//! in `FACE-02`..`FACE-05`.

pub mod eyebrow_overlay;
pub mod rig;
pub mod stencil;

pub use eyebrow_overlay::*;
pub use rig::*;
pub use stencil::*;
