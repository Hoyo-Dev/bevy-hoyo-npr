//! Asset loading, conversion and runtime validation (`src/assets/`).
//!
//! `MAT-07` provides the frozen runtime texture diagnostic surface
//! ([`diagnostics`]); `MAT-02` adds glTF/manifest conversion in
//! [`gltf`]/[`manifest`] and mounts [`AnimeAssetPlugin`](struct@AnimeAssetPlugin).

pub mod diagnostics;
pub mod gltf;
pub mod manifest;
pub mod smooth_normals;

pub use diagnostics::*;
pub use gltf::*;
pub use manifest::*;
pub use smooth_normals::*;
