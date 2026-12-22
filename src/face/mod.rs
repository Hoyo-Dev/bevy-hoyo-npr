//! Facial rendering features (`FACE-*`).
//!
//! This module currently exposes the frozen [`StencilSupport`] capability
//! probe that later eyebrow/overlay passes consume. Full face plugins land in
//! `FACE-01`..`FACE-05`.

pub mod rig;
pub mod stencil;

pub use rig::*;
pub use stencil::*;
