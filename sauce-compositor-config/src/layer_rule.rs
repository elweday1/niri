use std::str::FromStr;

use crate::animations::{Animation, Kind, SpringParams};
use crate::appearance::{
    BackgroundEffectRule, BlockOutFrom, CornerRadius, CustomShaderRule, ShadowRule,
};
use crate::utils::RegexEq;
use crate::window_rule::PopupsRule;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum LayerAnimationStyle {
    #[default]
    Auto,
    Scale,
    Slide,
    Fade,
}

impl FromStr for LayerAnimationStyle {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "auto" => Ok(Self::Auto),
            "scale" => Ok(Self::Scale),
            "slide" => Ok(Self::Slide),
            "fade" => Ok(Self::Fade),
            _ => Err("invalid animation_style; expected `auto`, `scale`, `slide`, or `fade`"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerRuleAnim(pub Animation);

impl Default for LayerRuleAnim {
    fn default() -> Self {
        Self(Animation {
            off: false,
            kind: Kind::Spring(SpringParams {
                damping_ratio: 0.92,
                stiffness: 520,
                epsilon: 0.0005,
            }),
        })
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct LayerRule {
    
    pub matches: Vec<Match>,
    
    pub excludes: Vec<Match>,

    
    pub opacity: Option<f32>,
    
    pub block_out_from: Option<BlockOutFrom>,
    
    pub shadow: ShadowRule,
    
    pub geometry_corner_radius: Option<CornerRadius>,
    
    pub place_within_backdrop: Option<bool>,
    
    pub focus_on_type_in_overview: Option<bool>,
    
    pub baba_is_float: Option<bool>,

    pub open_animation: Option<LayerRuleAnim>,

    pub close_animation: Option<LayerRuleAnim>,

    pub animation_style: Option<LayerAnimationStyle>,
    
    pub background_effect: BackgroundEffectRule,
    
    pub surface_shader: CustomShaderRule,
    
    pub popups: PopupsRule,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Match {
    
    pub namespace: Option<RegexEq>,
    
    pub at_startup: Option<bool>,
    
    pub layer: Option<sauce_compositor_ipc::Layer>,
}
