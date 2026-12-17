use sauce_compositor_config::layer_rule::{LayerAnimationStyle, LayerRule, Match};
use sauce_compositor_config::utils::MergeWith as _;
use sauce_compositor_config::{
    Animation, BackgroundEffect, BlockOutFrom, CornerRadius, CustomShaderEffect,
    ResolvedPopupsRules, ShadowRule,
};
use smithay::desktop::LayerSurface;
use smithay::wayland::shell::wlr_layer::Layer;

pub mod mapped;
pub use mapped::{ClosingLayer, MappedLayer};

/// Rules fully resolved for a layer-shell surface.
#[derive(Debug, Default, PartialEq)]
pub struct ResolvedLayerRules {
    /// Extra opacity to draw this layer surface with.
    pub opacity: Option<f32>,

    /// Whether to block out this layer surface from certain render targets.
    pub block_out_from: Option<BlockOutFrom>,

    /// Shadow overrides.
    pub shadow: ShadowRule,

    /// Corner radius to assume this layer surface has.
    pub geometry_corner_radius: Option<CornerRadius>,

    /// Whether to place this layer surface within the overview backdrop.
    pub place_within_backdrop: bool,

    /// Whether to focus this layer surface when typing in the overview.
    pub focus_on_type_in_overview: bool,

    /// Whether to bob this window up and down.
    pub baba_is_float: bool,

    /// Per-layer override for the open animation.
    pub open_animation: Option<Animation>,

    /// Per-layer override for the close animation.
    pub close_animation: Option<Animation>,

    /// Visual style of open/close animations.
    pub animation_style: LayerAnimationStyle,

    /// Background effect configuration.
    pub background_effect: BackgroundEffect,

    /// Custom surface post-process shader.
    pub surface_shader: Option<CustomShaderEffect>,

    /// Rules for this layer surface's popups.
    pub popups: ResolvedPopupsRules,
}

impl ResolvedLayerRules {
    pub fn has_animated_shader(&self) -> bool {
        self.background_effect
            .shader
            .as_ref()
            .is_some_and(|s| s.animated)
            || self.surface_shader.as_ref().is_some_and(|s| s.animated)
            || self
                .popups
                .background_effect
                .shader
                .as_ref()
                .is_some_and(|s| s.animated)
            || self
                .popups
                .surface_shader
                .as_ref()
                .is_some_and(|s| s.animated)
    }
}

impl ResolvedLayerRules {
    pub fn compute(rules: &[LayerRule], surface: &LayerSurface, is_at_startup: bool) -> Self {
        let _span = tracy_client::span!("ResolvedLayerRules::compute");

        let mut resolved = ResolvedLayerRules::default();

        for rule in rules {
            let matches = |m: &Match| {
                if let Some(at_startup) = m.at_startup {
                    if at_startup != is_at_startup {
                        return false;
                    }
                }

                surface_matches(surface, m)
            };

            if !(rule.matches.is_empty() || rule.matches.iter().any(matches)) {
                continue;
            }

            if rule.excludes.iter().any(matches) {
                continue;
            }

            if let Some(x) = rule.opacity {
                resolved.opacity = Some(x);
            }
            if let Some(x) = rule.block_out_from {
                resolved.block_out_from = Some(x);
            }
            if let Some(x) = rule.geometry_corner_radius {
                resolved.geometry_corner_radius = Some(x);
            }
            if let Some(x) = rule.place_within_backdrop {
                resolved.place_within_backdrop = x;
            }
            if let Some(x) = rule.focus_on_type_in_overview {
                resolved.focus_on_type_in_overview = x;
            }
            if let Some(x) = rule.baba_is_float {
                resolved.baba_is_float = x;
            }
            if let Some(x) = rule.open_animation {
                resolved.open_animation = Some(x.0);
            }
            if let Some(x) = rule.close_animation {
                resolved.close_animation = Some(x.0);
            }
            if let Some(x) = rule.animation_style {
                resolved.animation_style = x;
            }

            resolved.shadow.merge_with(&rule.shadow);

            resolved
                .background_effect
                .merge_with(&rule.background_effect);

            rule.surface_shader.apply_to(&mut resolved.surface_shader);

            resolved.popups.merge_with(&rule.popups);
        }

        resolved
    }
}

fn surface_matches(surface: &LayerSurface, m: &Match) -> bool {
    if let Some(namespace_re) = &m.namespace {
        if !namespace_re.0.is_match(surface.namespace()) {
            return false;
        }
    }

    if let Some(layer) = m.layer {
        let surface_layer = match surface.layer() {
            Layer::Background => sauce_compositor_ipc::Layer::Background,
            Layer::Bottom => sauce_compositor_ipc::Layer::Bottom,
            Layer::Top => sauce_compositor_ipc::Layer::Top,
            Layer::Overlay => sauce_compositor_ipc::Layer::Overlay,
        };
        if layer != surface_layer {
            return false;
        }
    }

    true
}
