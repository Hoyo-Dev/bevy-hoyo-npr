//! Depth-stencil capability probing and fallback selection (FND-07).
//!
//! Independent depth-stencil targets (for example the eyebrow overlay pass in
//! `FACE-01`) must pick a wgpu-compatible format in the frozen order
//! `Depth32FloatStencil8` -> `Depth24PlusStencil8` -> [`StencilSupport::Disabled`].
//! The pure CPU selection logic is split from the runtime device probe so the
//! fallback matrix is testable without a GPU or window.

use bevy::render::{
    render_resource::{TextureFormat, WgpuFeatures},
    renderer::RenderDevice,
};

/// Depth-stencil format support selected for independent stencil passes.
///
/// Frozen by `docs/architecture.md` §5.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StencilSupport {
    /// `Depth32FloatStencil8` is available.
    Depth32FloatStencil8,
    /// `Depth32FloatStencil8` is unavailable, but `Depth24PlusStencil8` is.
    Depth24PlusStencil8,
    /// No supported depth-stencil format; dependent passes must be skipped.
    Disabled,
}

impl StencilSupport {
    /// Selects the best supported depth-stencil format using the frozen
    /// fallback order.
    pub fn select_from(has_d32fs8: bool, has_d24s8: bool) -> Self {
        if has_d32fs8 {
            Self::Depth32FloatStencil8
        } else if has_d24s8 {
            Self::Depth24PlusStencil8
        } else {
            Self::Disabled
        }
    }

    /// Returns the wgpu texture format for this capability, if any.
    pub fn texture_format(self) -> Option<TextureFormat> {
        match self {
            Self::Depth32FloatStencil8 => Some(TextureFormat::Depth32FloatStencil8),
            Self::Depth24PlusStencil8 => Some(TextureFormat::Depth24PlusStencil8),
            Self::Disabled => None,
        }
    }

    /// Probes the active render device for depth-stencil format support.
    ///
    /// `Depth32FloatStencil8` requires the optional
    /// [`WgpuFeatures::DEPTH32FLOAT_STENCIL8`] feature. `Depth24PlusStencil8`
    /// is a core WebGPU format that wgpu exposes on every backend, so it is
    /// always reported as available at runtime; the pure selection helper
    /// still accepts its boolean explicitly for CPU fallback testing.
    pub fn probe_render_device(render_device: &RenderDevice) -> Self {
        let has_d32fs8 = render_device
            .features()
            .contains(WgpuFeatures::DEPTH32FLOAT_STENCIL8);
        let has_d24s8 = true;
        Self::select_from(has_d32fs8, has_d24s8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_from_prefers_depth32_float_stencil8() {
        assert_eq!(
            StencilSupport::select_from(true, true),
            StencilSupport::Depth32FloatStencil8
        );
        assert_eq!(
            StencilSupport::select_from(true, false),
            StencilSupport::Depth32FloatStencil8
        );
    }

    #[test]
    fn select_from_falls_back_to_depth24_plus_stencil8() {
        assert_eq!(
            StencilSupport::select_from(false, true),
            StencilSupport::Depth24PlusStencil8
        );
    }

    #[test]
    fn select_from_disables_when_no_format_is_available() {
        assert_eq!(
            StencilSupport::select_from(false, false),
            StencilSupport::Disabled
        );
    }

    #[test]
    fn texture_format_matches_selected_variant() {
        assert_eq!(
            StencilSupport::Depth32FloatStencil8.texture_format(),
            Some(TextureFormat::Depth32FloatStencil8)
        );
        assert_eq!(
            StencilSupport::Depth24PlusStencil8.texture_format(),
            Some(TextureFormat::Depth24PlusStencil8)
        );
        assert_eq!(StencilSupport::Disabled.texture_format(), None);
    }
}
