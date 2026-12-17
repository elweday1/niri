use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::ops::{Mul, MulAssign};
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;
use smithay::backend::renderer::Color32F;

use crate::utils::{expand_home_path, Flag, MergeWith};
use crate::FloatOrInt;

pub const DEFAULT_BACKGROUND_COLOR: Color = Color::from_array_unpremul([0.25, 0.25, 0.25, 1.]);
pub const DEFAULT_BACKDROP_COLOR: Color = Color::from_array_unpremul([0.15, 0.15, 0.15, 1.]);

/// RGB color in [0, 1] with unpremultiplied alpha.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn new_unpremul(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_rgba8_unpremul(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self::from_array_unpremul([r, g, b, a].map(|x| x as f32 / 255.))
    }

    pub fn from_array_premul([r, g, b, a]: [f32; 4]) -> Self {
        let a = a.clamp(0., 1.);

        if a == 0. {
            Self::new_unpremul(0., 0., 0., 0.)
        } else {
            Self {
                r: (r / a).clamp(0., 1.),
                g: (g / a).clamp(0., 1.),
                b: (b / a).clamp(0., 1.),
                a,
            }
        }
    }

    pub const fn from_array_unpremul([r, g, b, a]: [f32; 4]) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_color32f(color: Color32F) -> Self {
        Self::from_array_premul(color.components())
    }

    pub fn to_array_unpremul(self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }

    pub fn to_array_premul(self) -> [f32; 4] {
        let [r, g, b, a] = [self.r, self.g, self.b, self.a];
        [r * a, g * a, b * a, a]
    }
}

impl Mul<f32> for Color {
    type Output = Self;

    fn mul(mut self, rhs: f32) -> Self::Output {
        self.a *= rhs;
        self
    }
}

impl MulAssign<f32> for Color {
    fn mul_assign(&mut self, rhs: f32) {
        self.a *= rhs;
    }
}

impl From<Color> for Color32F {
    fn from(value: Color) -> Self {
        Color32F::from(value.to_array_premul())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gradient {
    
    pub from: Color,
    
    pub to: Color,
    
    pub angle: i16,
    
    pub relative_to: GradientRelativeTo,
    
    pub in_: GradientInterpolation,
}

impl From<Color> for Gradient {
    fn from(value: Color) -> Self {
        Self {
            from: value,
            to: value,
            angle: 0,
            relative_to: GradientRelativeTo::Window,
            in_: GradientInterpolation::default(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum GradientRelativeTo {
    #[default]
    Window,
    WorkspaceView,
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct GradientInterpolation {
    pub color_space: GradientColorSpace,
    pub hue_interpolation: HueInterpolation,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum GradientColorSpace {
    #[default]
    Srgb,
    SrgbLinear,
    Oklab,
    Oklch,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum HueInterpolation {
    #[default]
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct CornerRadius {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl From<CornerRadius> for [f32; 4] {
    fn from(value: CornerRadius) -> Self {
        [
            value.top_left,
            value.top_right,
            value.bottom_right,
            value.bottom_left,
        ]
    }
}

impl From<f32> for CornerRadius {
    fn from(value: f32) -> Self {
        Self {
            top_left: value,
            top_right: value,
            bottom_right: value,
            bottom_left: value,
        }
    }
}

impl CornerRadius {
    pub fn fit_to(self, width: f32, height: f32) -> Self {
        // Like in CSS: https://drafts.csswg.org/css-backgrounds/#corner-overlap
        let reduction = f32::min(
            f32::min(
                width / (self.top_left + self.top_right),
                width / (self.bottom_left + self.bottom_right),
            ),
            f32::min(
                height / (self.top_left + self.bottom_left),
                height / (self.top_right + self.bottom_right),
            ),
        );
        let reduction = f32::min(1., reduction);

        Self {
            top_left: self.top_left * reduction,
            top_right: self.top_right * reduction,
            bottom_right: self.bottom_right * reduction,
            bottom_left: self.bottom_left * reduction,
        }
    }

    pub fn expanded_by(mut self, width: f32) -> Self {
        // Radius = 0 is preserved, so that square corners remain square.
        if self.top_left > 0. {
            self.top_left += width;
        }
        if self.top_right > 0. {
            self.top_right += width;
        }
        if self.bottom_right > 0. {
            self.bottom_right += width;
        }
        if self.bottom_left > 0. {
            self.bottom_left += width;
        }

        if width < 0. {
            self.top_left = self.top_left.max(0.);
            self.top_right = self.top_right.max(0.);
            self.bottom_left = self.bottom_left.max(0.);
            self.bottom_right = self.bottom_right.max(0.);
        }

        self
    }

    pub fn scaled_by(self, scale: f32) -> Self {
        Self {
            top_left: self.top_left * scale,
            top_right: self.top_right * scale,
            bottom_right: self.bottom_right * scale,
            bottom_left: self.bottom_left * scale,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusRing {
    pub off: bool,
    pub width: f64,
    pub active_color: Color,
    pub inactive_color: Color,
    pub urgent_color: Color,
    pub active_gradient: Option<Gradient>,
    pub inactive_gradient: Option<Gradient>,
    pub urgent_gradient: Option<Gradient>,
}

impl Default for FocusRing {
    fn default() -> Self {
        Self {
            off: false,
            width: 4.,
            active_color: Color::from_rgba8_unpremul(127, 200, 255, 255),
            inactive_color: Color::from_rgba8_unpremul(80, 80, 80, 255),
            urgent_color: Color::from_rgba8_unpremul(155, 0, 0, 255),
            active_gradient: None,
            inactive_gradient: None,
            urgent_gradient: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub off: bool,
    pub width: f64,
    pub active_color: Color,
    pub inactive_color: Color,
    pub urgent_color: Color,
    pub active_gradient: Option<Gradient>,
    pub inactive_gradient: Option<Gradient>,
    pub urgent_gradient: Option<Gradient>,
}

impl Default for Border {
    fn default() -> Self {
        Self {
            off: true,
            width: 4.,
            active_color: Color::from_rgba8_unpremul(255, 200, 127, 255),
            inactive_color: Color::from_rgba8_unpremul(80, 80, 80, 255),
            urgent_color: Color::from_rgba8_unpremul(155, 0, 0, 255),
            active_gradient: None,
            inactive_gradient: None,
            urgent_gradient: None,
        }
    }
}

impl From<Border> for FocusRing {
    fn from(value: Border) -> Self {
        Self {
            off: value.off,
            width: value.width,
            active_color: value.active_color,
            inactive_color: value.inactive_color,
            urgent_color: value.urgent_color,
            active_gradient: value.active_gradient,
            inactive_gradient: value.inactive_gradient,
            urgent_gradient: value.urgent_gradient,
        }
    }
}

impl From<FocusRing> for Border {
    fn from(value: FocusRing) -> Self {
        Self {
            off: value.off,
            width: value.width,
            active_color: value.active_color,
            inactive_color: value.inactive_color,
            urgent_color: value.urgent_color,
            active_gradient: value.active_gradient,
            inactive_gradient: value.inactive_gradient,
            urgent_gradient: value.urgent_gradient,
        }
    }
}

impl MergeWith<BorderRule> for Border {
    fn merge_with(&mut self, part: &BorderRule) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge!((self, part), width);

        merge_color_gradient!(
            (self, part),
            (active_color, active_gradient),
            (inactive_color, inactive_gradient),
            (urgent_color, urgent_gradient),
        );
    }
}

impl MergeWith<BorderRule> for FocusRing {
    fn merge_with(&mut self, part: &BorderRule) {
        let mut x = Border::from(*self);
        x.merge_with(part);
        *self = FocusRing::from(x);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub on: bool,
    pub offset: ShadowOffset,
    pub softness: f64,
    pub spread: f64,
    pub draw_behind_window: bool,
    pub color: Color,
    pub inactive_color: Option<Color>,
}

impl Default for Shadow {
    fn default() -> Self {
        Self {
            on: false,
            offset: ShadowOffset {
                x: FloatOrInt(0.),
                y: FloatOrInt(5.),
            },
            softness: 30.,
            spread: 5.,
            draw_behind_window: false,
            color: Color::from_rgba8_unpremul(0, 0, 0, 0x77),
            inactive_color: None,
        }
    }
}

impl MergeWith<ShadowRule> for Shadow {
    fn merge_with(&mut self, part: &ShadowRule) {
        self.on |= part.on;
        if part.off {
            self.on = false;
        }

        merge!((self, part), softness, spread);

        merge_clone!((self, part), offset, draw_behind_window, color);

        merge_clone_opt!((self, part), inactive_color);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowOffset {
    
    pub x: FloatOrInt<-65535, 65535>,
    
    pub y: FloatOrInt<-65535, 65535>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkspaceShadow {
    pub off: bool,
    pub offset: ShadowOffset,
    pub softness: f64,
    pub spread: f64,
    pub color: Color,
}

impl Default for WorkspaceShadow {
    fn default() -> Self {
        Self {
            off: false,
            offset: ShadowOffset {
                x: FloatOrInt(0.),
                y: FloatOrInt(10.),
            },
            softness: 40.,
            spread: 10.,
            color: Color::from_rgba8_unpremul(0, 0, 0, 0x50),
        }
    }
}

impl From<WorkspaceShadow> for Shadow {
    fn from(value: WorkspaceShadow) -> Self {
        Self {
            on: !value.off,
            offset: value.offset,
            softness: value.softness,
            spread: value.spread,
            draw_behind_window: false,
            color: value.color,
            inactive_color: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkspaceShadowPart {
    
    pub off: bool,
    
    pub on: bool,
    
    pub offset: Option<ShadowOffset>,
    
    pub softness: Option<FloatOrInt<0, 1024>>,
    
    pub spread: Option<FloatOrInt<-1024, 1024>>,
    
    pub color: Option<Color>,
}

impl MergeWith<WorkspaceShadowPart> for WorkspaceShadow {
    fn merge_with(&mut self, part: &WorkspaceShadowPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge_clone!((self, part), offset, color);
        merge!((self, part), softness, spread);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabIndicator {
    pub off: bool,
    pub hide_when_single_tab: bool,
    pub place_within_column: bool,
    pub gap: f64,
    pub width: f64,
    pub length: TabIndicatorLength,
    pub position: TabIndicatorPosition,
    pub gaps_between_tabs: f64,
    pub corner_radius: f64,
    pub active_color: Option<Color>,
    pub inactive_color: Option<Color>,
    pub urgent_color: Option<Color>,
    pub active_gradient: Option<Gradient>,
    pub inactive_gradient: Option<Gradient>,
    pub urgent_gradient: Option<Gradient>,
}

impl Default for TabIndicator {
    fn default() -> Self {
        Self {
            off: false,
            hide_when_single_tab: false,
            place_within_column: false,
            gap: 5.,
            width: 4.,
            length: TabIndicatorLength {
                total_proportion: Some(0.5),
            },
            position: TabIndicatorPosition::Left,
            gaps_between_tabs: 0.,
            corner_radius: 0.,
            active_color: None,
            inactive_color: None,
            urgent_color: None,
            active_gradient: None,
            inactive_gradient: None,
            urgent_gradient: None,
        }
    }
}

impl MergeWith<TabIndicatorPart> for TabIndicator {
    fn merge_with(&mut self, part: &TabIndicatorPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge!(
            (self, part),
            hide_when_single_tab,
            place_within_column,
            gap,
            width,
            gaps_between_tabs,
            corner_radius,
        );

        merge_clone!((self, part), length, position);

        merge_color_gradient_opt!(
            (self, part),
            (active_color, active_gradient),
            (inactive_color, inactive_gradient),
            (urgent_color, urgent_gradient),
        );
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct TabIndicatorPart {
    
    pub off: bool,
    
    pub on: bool,
    
    pub hide_when_single_tab: Option<Flag>,
    
    pub place_within_column: Option<Flag>,
    
    pub gap: Option<FloatOrInt<-65535, 65535>>,
    
    pub width: Option<FloatOrInt<0, 65535>>,
    
    pub length: Option<TabIndicatorLength>,
    
    pub position: Option<TabIndicatorPosition>,
    
    pub gaps_between_tabs: Option<FloatOrInt<0, 65535>>,
    
    pub corner_radius: Option<FloatOrInt<0, 65535>>,
    
    pub active_color: Option<Color>,
    
    pub inactive_color: Option<Color>,
    
    pub urgent_color: Option<Color>,
    
    pub active_gradient: Option<Gradient>,
    
    pub inactive_gradient: Option<Gradient>,
    
    pub urgent_gradient: Option<Gradient>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabIndicatorLength {
    
    pub total_proportion: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TabIndicatorPosition {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InsertHint {
    pub off: bool,
    pub color: Color,
    pub gradient: Option<Gradient>,
}

impl Default for InsertHint {
    fn default() -> Self {
        Self {
            off: false,
            color: Color::from_rgba8_unpremul(127, 200, 255, 128),
            gradient: None,
        }
    }
}

impl MergeWith<InsertHintPart> for InsertHint {
    fn merge_with(&mut self, part: &InsertHintPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge_color_gradient!((self, part), (color, gradient));
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct InsertHintPart {
    
    pub off: bool,
    
    pub on: bool,
    
    pub color: Option<Color>,
    
    pub gradient: Option<Gradient>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockOutFrom {
    
    pub target: BlockOutTarget,
    
    pub kind: BlockOutKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockOutTarget {
    Screencast,
    ScreenCapture,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum BlockOutKind {
    #[default]
    Fill,
    Hide,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct BorderRule {
    
    pub off: bool,
    
    pub on: bool,
    
    pub width: Option<FloatOrInt<0, 65535>>,
    
    pub active_color: Option<Color>,
    
    pub inactive_color: Option<Color>,
    
    pub urgent_color: Option<Color>,
    
    pub active_gradient: Option<Gradient>,
    
    pub inactive_gradient: Option<Gradient>,
    
    pub urgent_gradient: Option<Gradient>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ShadowRule {
    
    pub off: bool,
    
    pub on: bool,
    
    pub offset: Option<ShadowOffset>,
    
    pub softness: Option<FloatOrInt<0, 1024>>,
    
    pub spread: Option<FloatOrInt<-1024, 1024>>,
    
    pub draw_behind_window: Option<bool>,
    
    pub color: Option<Color>,
    
    pub inactive_color: Option<Color>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct TabIndicatorRule {
    
    pub active_color: Option<Color>,
    
    pub inactive_color: Option<Color>,
    
    pub urgent_color: Option<Color>,
    
    pub active_gradient: Option<Gradient>,
    
    pub inactive_gradient: Option<Gradient>,
    
    pub urgent_gradient: Option<Gradient>,
}

impl MergeWith<Self> for BorderRule {
    fn merge_with(&mut self, part: &Self) {
        merge_on_off!((self, part));

        merge_clone_opt!((self, part), width);

        merge_color_gradient_opt!(
            (self, part),
            (active_color, active_gradient),
            (inactive_color, inactive_gradient),
            (urgent_color, urgent_gradient),
        );
    }
}

impl MergeWith<Self> for ShadowRule {
    fn merge_with(&mut self, part: &Self) {
        merge_on_off!((self, part));

        merge_clone_opt!(
            (self, part),
            offset,
            softness,
            spread,
            draw_behind_window,
            color,
            inactive_color,
        );
    }
}

impl MergeWith<Self> for TabIndicatorRule {
    fn merge_with(&mut self, part: &Self) {
        merge_color_gradient_opt!(
            (self, part),
            (active_color, active_gradient),
            (inactive_color, inactive_gradient),
            (urgent_color, urgent_gradient),
        );
    }
}

impl FromStr for GradientInterpolation {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut iter = s.split_whitespace();
        let in_part1 = iter.next();
        let in_part2 = iter.next();
        let in_part3 = iter.next();

        let Some(in_part1) = in_part1 else {
            return Err(format!("missing color space"));
        };

        let color = match in_part1 {
            "srgb" => GradientColorSpace::Srgb,
            "srgb-linear" => GradientColorSpace::SrgbLinear,
            "oklab" => GradientColorSpace::Oklab,
            "oklch" => GradientColorSpace::Oklch,
            x => {
                return Err(format!(
                    "invalid color space {x}; can be srgb, srgb-linear, oklab or oklch"
                ))
            }
        };

        let interpolation = if let Some(in_part2) = in_part2 {
            if color != GradientColorSpace::Oklch {
                return Err(format!("only oklch color space can have hue interpolation"));
            }

            if in_part3 != Some("hue") {
                return Err(format!(
                    "interpolation must end with \"hue\", like \"oklch shorter hue\""
                ));
            } else if iter.next().is_some() {
                return Err(format!("unexpected text after hue interpolation"));
            } else {
                match in_part2 {
                    "shorter" => HueInterpolation::Shorter,
                    "longer" => HueInterpolation::Longer,
                    "increasing" => HueInterpolation::Increasing,
                    "decreasing" => HueInterpolation::Decreasing,
                    x => {
                        return Err(format!(
                            "invalid hue interpolation {x}; \
                             can be shorter, longer, increasing, decreasing"
                        ))
                    }
                }
            }
        } else {
            HueInterpolation::default()
        };

        Ok(Self {
            color_space: color,
            hue_interpolation: interpolation,
        })
    }
}

impl FromStr for Color {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let color = csscolorparser::parse(s)
            .map_err(|e| e.to_string())?
            .clamp()
            .to_array();
        Ok(Self::from_array_unpremul(color))
    }
}

struct ColorRgba {
    
    r: u8,
    
    g: u8,
    
    b: u8,
    
    a: u8,
}

impl From<ColorRgba> for Color {
    fn from(value: ColorRgba) -> Self {
        let ColorRgba { r, g, b, a } = value;
        Self::from_array_unpremul([r, g, b, a].map(|x| x as f32 / 255.))
    }
}

// Manual impl to allow both one-argument string and 4-argument RGBA forms.




#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blur {
    pub off: bool,
    pub passes: u8,
    pub offset: f64,
    pub noise: f64,
    pub saturation: f64,
}

impl Default for Blur {
    fn default() -> Self {
        Self {
            off: false,
            passes: 3,
            offset: 3.,
            noise: 0.02,
            saturation: 1.5,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct BlurPart {
    
    pub off: bool,
    
    pub on: bool,
    
    pub passes: Option<u8>,
    
    pub offset: Option<FloatOrInt<0, 100>>,
    
    pub noise: Option<FloatOrInt<0, 1000>>,
    
    pub saturation: Option<FloatOrInt<0, 1000>>,
}

impl MergeWith<BlurPart> for Blur {
    fn merge_with(&mut self, part: &BlurPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge_clone!((self, part), passes);
        merge!((self, part), offset, noise, saturation);
    }
}

/// Typed uniform value passed via `param "name" ...` to a custom backdrop or surface shader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShaderParamValue {
    Float(f32),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
}

impl ShaderParamValue {
    pub fn glsl_type(self) -> &'static str {
        match self {
            Self::Float(_) => "float",
            Self::Vec2(_) => "vec2",
            Self::Vec3(_) => "vec3",
            Self::Vec4(_) => "vec4",
        }
    }

    pub fn type_tag(self) -> u8 {
        match self {
            Self::Float(_) => 1,
            Self::Vec2(_) => 2,
            Self::Vec3(_) => 3,
            Self::Vec4(_) => 4,
        }
    }
}

/// Named uniform parameter passed from KDL to a custom shader.
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderParam {
    pub name: String,
    pub value: ShaderParamValue,
}

/// Resolved custom GLSL fragment shader effect (backdrop or surface).
#[derive(Debug, Clone, PartialEq)]
pub struct CustomShaderEffect {
    /// GLSL fragment shader body defining `backdrop_color(...)` or `surface_color(...)`.
    pub source: Arc<String>,
    /// Optional logical-pixel bleed padding around the surface (for backdrop refraction/glow).
    pub pad: f32,
    /// Whether this shader continuously animates via `niri_time` (triggers continuous redraws).
    pub animated: bool,
    /// Whether a surface shader preserves input alpha (enables hardware opaque-region occlusion culling).
    pub preserves_alpha: bool,
    /// User-configured uniform parameters (`param "name" ...`).
    pub params: Arc<Vec<ShaderParam>>,
}

impl CustomShaderEffect {
    /// Stable program cache key derived from GLSL source and uniform parameter signature
    /// (parameter names + types, NOT parameter values — so tweaking param values never recompiles).
    pub fn program_cache_key(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.source.hash(&mut hasher);
        self.params.len().hash(&mut hasher);
        for p in self.params.iter() {
            p.name.hash(&mut hasher);
            p.value.type_tag().hash(&mut hasher);
        }
        hasher.finish()
    }

    fn apply_patch(
        &mut self,
        pad: Option<f32>,
        animated: Option<bool>,
        preserves_alpha: Option<bool>,
        params: &[ShaderParam],
    ) {
        if let Some(p) = pad {
            self.pad = p;
        }
        if let Some(a) = animated {
            self.animated = a;
        }
        if let Some(pa) = preserves_alpha {
            self.preserves_alpha = pa;
        }
        if !params.is_empty() {
            let merged = Arc::make_mut(&mut self.params);
            for param in params {
                if let Some(existing) = merged.iter_mut().find(|x| x.name == param.name) {
                    existing.value = param.value;
                } else {
                    merged.push(param.clone());
                }
            }
        }
    }
}

/// Rule-level custom shader directive supporting full assignment, partial parameter overrides, or `off`.
#[derive(Debug, Default, Clone, PartialEq)]
pub enum CustomShaderRule {
    #[default]
    Unset,
    Off,
    Set(CustomShaderEffect),
    Patch {
        pad: Option<f32>,
        animated: Option<bool>,
        preserves_alpha: Option<bool>,
        params: Vec<ShaderParam>,
    },
}

impl CustomShaderRule {
    pub fn apply_to(&self, target: &mut Option<CustomShaderEffect>) {
        match self {
            Self::Unset => {}
            Self::Off => {
                *target = None;
            }
            Self::Set(effect) => {
                *target = Some(effect.clone());
            }
            Self::Patch {
                pad,
                animated,
                preserves_alpha,
                params,
            } => {
                if let Some(existing) = target.as_mut() {
                    existing.apply_patch(*pad, *animated, *preserves_alpha, params);
                }
            }
        }
    }
}

fn is_valid_glsl_param_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    // Reserve `niri_*` and GLSL `gl_*` prefixes for compositor/driver built-ins.
    !name.starts_with("niri_") && !name.starts_with("gl_")
}





#[derive(Debug, Default, Clone, PartialEq)]
pub struct BackgroundEffectRule {
    
    pub xray: Option<bool>,
    
    pub blur: Option<bool>,
    
    pub noise: Option<FloatOrInt<0, 1000>>,
    
    pub saturation: Option<FloatOrInt<0, 1000>>,
    
    pub shader: CustomShaderRule,
}

/// Resolved background effect rule.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct BackgroundEffect {
    /// Whether to render with xray effect (see through).
    ///
    /// - `None`: xray if any background effect is active
    /// - `Some(false)`: no xray
    /// - `Some(true)`: xray even if no other background effect is active
    pub xray: Option<bool>,

    /// Whether to blur the background.
    ///
    /// - `None`: blur when the window/layer requests it (e.g. through ext-background-effect
    ///   protocol)
    /// - `Some(false)`: never blur
    /// - `Some(true)`: always blur
    pub blur: Option<bool>,

    pub noise: Option<f64>,
    pub saturation: Option<f64>,

    /// Optional hot-reloadable custom GLSL backdrop shader effect.
    pub shader: Option<CustomShaderEffect>,
}

impl MergeWith<BackgroundEffectRule> for BackgroundEffect {
    fn merge_with(&mut self, part: &BackgroundEffectRule) {
        merge_clone_opt!((self, part), xray, blur);

        if let Some(x) = part.noise {
            self.noise = Some(x.0);
        }

        if let Some(x) = part.saturation {
            self.saturation = Some(x.0);
        }

        part.shader.apply_to(&mut self.shader);
    }
}

