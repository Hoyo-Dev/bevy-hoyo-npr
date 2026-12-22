//! Facial rendering features (`FACE-*`).
//!
//! This module exposes the frozen [`StencilSupport`] capability probe, rig
//! sync, and [`EyebrowOverlayPlugin`] (`FACE-01`). Remaining face plugins land
//! in `FACE-02`..`FACE-05`.

pub mod contact_shadow;
pub mod eyebrow_overlay;
pub mod hair_shadow;
pub mod posm;
pub mod rig;
pub mod stencil;

pub use contact_shadow::*;
pub use eyebrow_overlay::*;
pub use hair_shadow::*;
pub use posm::*;
pub use rig::*;
pub use stencil::*;
