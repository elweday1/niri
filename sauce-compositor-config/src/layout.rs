use sauce_compositor_ipc::{ColumnDisplay, SizeChange};

use crate::appearance::{
    Border, FocusRing, InsertHint, Shadow, TabIndicator, DEFAULT_BACKGROUND_COLOR,
};
use crate::utils::{Flag, MergeWith};
use crate::{BorderRule, Color, FloatOrInt, InsertHintPart, ShadowRule, TabIndicatorPart};

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub focus_ring: FocusRing,
    pub border: Border,
    pub shadow: Shadow,
    pub tab_indicator: TabIndicator,
    pub insert_hint: InsertHint,
    pub preset_column_widths: Vec<PresetSize>,
    pub default_column_width: Option<PresetSize>,
    pub preset_window_heights: Vec<PresetSize>,
    pub center_focused_column: CenterFocusedColumn,
    pub always_center_single_column: bool,
    pub empty_workspace_above_first: bool,
    pub default_column_display: ColumnDisplay,
    pub auto_tab: AutoTab,
    pub gaps: f64,
    pub struts: Struts,
    pub background_color: Color,
    pub fullscreen_backdrop_color: Color,
    pub magnetic_snap_px: f64,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            focus_ring: FocusRing::default(),
            border: Border::default(),
            shadow: Shadow::default(),
            tab_indicator: TabIndicator::default(),
            insert_hint: InsertHint::default(),
            preset_column_widths: vec![
                PresetSize::Proportion(1. / 3.),
                PresetSize::Proportion(0.5),
                PresetSize::Proportion(2. / 3.),
            ],
            default_column_width: Some(PresetSize::Proportion(0.5)),
            center_focused_column: CenterFocusedColumn::Never,
            always_center_single_column: false,
            empty_workspace_above_first: false,
            default_column_display: ColumnDisplay::Normal,
            auto_tab: AutoTab::default(),
            gaps: 16.,
            struts: Struts::default(),
            preset_window_heights: vec![
                PresetSize::Proportion(1. / 3.),
                PresetSize::Proportion(0.5),
                PresetSize::Proportion(2. / 3.),
            ],
            background_color: DEFAULT_BACKGROUND_COLOR,
            fullscreen_backdrop_color: Color::from_array_unpremul([0., 0., 0., 1.]),
            magnetic_snap_px: 12.0,
        }
    }
}

impl MergeWith<LayoutPart> for Layout {
    fn merge_with(&mut self, part: &LayoutPart) {
        merge!(
            (self, part),
            focus_ring,
            border,
            shadow,
            tab_indicator,
            insert_hint,
            always_center_single_column,
            empty_workspace_above_first,
            auto_tab,
            gaps,
        );

        merge_clone!(
            (self, part),
            preset_column_widths,
            preset_window_heights,
            center_focused_column,
            default_column_display,
            struts,
            background_color,
            fullscreen_backdrop_color,
        );

        if let Some(x) = part.default_column_width {
            self.default_column_width = x.0;
        }

        if self.preset_column_widths.is_empty() {
            self.preset_column_widths = Layout::default().preset_column_widths;
        }

        if self.preset_window_heights.is_empty() {
            self.preset_window_heights = Layout::default().preset_window_heights;
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct LayoutPart {
    
    pub focus_ring: Option<BorderRule>,
    
    pub border: Option<BorderRule>,
    
    pub shadow: Option<ShadowRule>,
    
    pub tab_indicator: Option<TabIndicatorPart>,
    
    pub insert_hint: Option<InsertHintPart>,
    
    pub preset_column_widths: Option<Vec<PresetSize>>,
    
    pub default_column_width: Option<DefaultPresetSize>,
    
    pub preset_window_heights: Option<Vec<PresetSize>>,
    
    pub center_focused_column: Option<CenterFocusedColumn>,
    
    pub always_center_single_column: Option<Flag>,
    
    pub empty_workspace_above_first: Option<Flag>,
    
    pub default_column_display: Option<ColumnDisplay>,
    
    pub auto_tab: Option<AutoTabPart>,
    
    pub gaps: Option<FloatOrInt<0, 65535>>,
    
    pub struts: Option<Struts>,
    
    pub background_color: Option<Color>,
    
    pub fullscreen_backdrop_color: Option<Color>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AutoTab {
    pub same_app: bool,
    pub same_category: bool,
    pub on_viewport_full: bool,
    pub with_parent: bool,
}

impl MergeWith<AutoTabPart> for AutoTab {
    fn merge_with(&mut self, part: &AutoTabPart) {
        merge!(
            (self, part),
            same_app,
            same_category,
            on_viewport_full,
            with_parent,
        );
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AutoTabPart {
    pub same_app: Option<Flag>,
    pub same_category: Option<Flag>,
    pub on_viewport_full: Option<Flag>,
    pub with_parent: Option<Flag>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PresetSize {
    Proportion( f64),
    Fixed( i32),
}

impl From<PresetSize> for SizeChange {
    fn from(value: PresetSize) -> Self {
        match value {
            PresetSize::Proportion(prop) => SizeChange::SetProportion(prop * 100.),
            PresetSize::Fixed(fixed) => SizeChange::SetFixed(fixed),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DefaultPresetSize(pub Option<PresetSize>);

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Struts {
    
    pub left: FloatOrInt<-65535, 65535>,
    
    pub right: FloatOrInt<-65535, 65535>,
    
    pub top: FloatOrInt<-65535, 65535>,
    
    pub bottom: FloatOrInt<-65535, 65535>,
}

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub enum CenterFocusedColumn {
    /// Focusing a column will not center the column.
    #[default]
    Never,
    /// The focused column will always be centered.
    Always,
    /// Focusing a column will center it if it doesn't fit on the screen together with the
    /// previously focused column.
    OnOverflow,
}


