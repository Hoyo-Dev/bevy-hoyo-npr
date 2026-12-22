//! Asset loading, conversion and runtime validation (`src/assets/`).
//!
//! This module currently exposes the frozen `MAT-07` runtime texture
//! diagnostic surface ([`diagnostics`]). `MAT-02` adds glTF/manifest conversion
//! in `gltf.rs`/`manifest.rs`, `OUT-01` adds `smooth_normals.rs`, and both mount
//! [`AnimeAssetDiagnosticsPlugin`] / [`validate_material_textures`] from the
//! asset pipeline.

pub mod diagnostics;

pub use diagnostics::*;
