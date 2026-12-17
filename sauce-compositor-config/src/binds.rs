use std::str::FromStr;
use std::time::Duration;

use bitflags::bitflags;
use sauce_compositor_ipc::{
    ColumnDisplay, LayoutSwitchTarget, PositionChange, SizeChange, WorkspaceReferenceArg,
};
use smithay::input::keyboard::keysyms::KEY_NoSymbol;
use smithay::input::keyboard::xkb::{keysym_from_name, KEYSYM_CASE_INSENSITIVE, KEYSYM_NO_FLAGS};
use smithay::input::keyboard::Keysym;
use tracing::warn;

use crate::input::ModKey;
use crate::recent_windows::{MruDirection, MruFilter, MruScope};
use crate::utils::{MergeWith};

#[derive(Debug, Default, PartialEq)]
pub struct Binds(pub Vec<Bind>);

#[derive(Debug, Clone, PartialEq)]
pub struct Bind {
    pub key: Key,
    pub action: BoundAction,
    pub repeat: bool,
    pub pass_through: Option<bool>,
    pub cooldown: Option<Duration>,
    pub allow_when_locked: bool,
    pub allow_inhibiting: bool,
    pub hotkey_overlay_title: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BoundAction {
    Press(Action),
    Release(Action),
    Both { press: Action, release: Action },
}

impl Bind {
    pub fn has_press(&self) -> bool {
        matches!(
            self.action,
            BoundAction::Press(_) | BoundAction::Both { .. }
        )
    }

    pub fn has_release(&self) -> bool {
        matches!(
            self.action,
            BoundAction::Release(_) | BoundAction::Both { .. }
        )
    }

    pub fn press_action(&self) -> Option<&Action> {
        match &self.action {
            BoundAction::Press(action) => Some(action),
            BoundAction::Both { press, .. } => Some(press),
            BoundAction::Release(_) => None,
        }
    }

    pub fn release_action(&self) -> Option<&Action> {
        match &self.action {
            BoundAction::Release(action) => Some(action),
            BoundAction::Both { release, .. } => Some(release),
            BoundAction::Press(_) => None,
        }
    }

    pub fn into_action(self, pressed: bool) -> Option<Action> {
        match (self.action, pressed) {
            (BoundAction::Press(action), true) | (BoundAction::Release(action), false) => {
                Some(action)
            }
            (BoundAction::Both { press, .. }, true) => Some(press),
            (BoundAction::Both { release, .. }, false) => Some(release),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub struct Key {
    pub trigger: Trigger,
    pub modifiers: Modifiers,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub enum Trigger {
    Keysym(Keysym),
    CompositorMod,
    Modifier(ModKey),
    MouseLeft,
    MouseRight,
    MouseMiddle,
    MouseBack,
    MouseForward,
    WheelScrollDown,
    WheelScrollUp,
    WheelScrollLeft,
    WheelScrollRight,
    TouchpadScrollDown,
    TouchpadScrollUp,
    TouchpadScrollLeft,
    TouchpadScrollRight,
    TabletStylusButton1,
    TabletStylusButton2,
    TabletStylusButton3,
}

/// Returns whether `keysym` is a modifier key like `Shift_L`.
///
/// This function matches what the niri config considers modifiers.
/// So, it does not correspond exactly to `keysym.is_modifier_key()`.
/// For example, unlike XKB, `Caps_Lock` and `ISO_Next_Group` aren't considered modifiers.
pub fn is_keysym_modifier(keysym: Keysym) -> bool {
    ModKey::from_keysym(keysym).is_some()
}

impl Trigger {
    pub fn is_modifier(self) -> bool {
        match self {
            Self::CompositorMod | Self::Modifier(_) => true,
            Self::Keysym(keysym) => is_keysym_modifier(keysym),
            _ => false,
        }
    }

    pub fn is_generic_modifier(self) -> bool {
        matches!(self, Self::CompositorMod | Self::Modifier(_))
    }

    /// The modifier flags that this trigger sets, if it is a modifier key.
    pub fn implied_modifier(self) -> Modifiers {
        match self {
            Self::CompositorMod => Modifiers::COMPOSITOR,
            Self::Modifier(modifier) => modifier.to_modifiers(),
            Self::Keysym(keysym) => ModKey::from_keysym(keysym)
                .map_or(Modifiers::empty(), |modifier| modifier.to_modifiers()),
            _ => Modifiers::empty(),
        }
    }

    pub fn is_keyboard(self) -> bool {
        matches!(
            self,
            Trigger::Keysym(_) | Trigger::CompositorMod | Trigger::Modifier(_)
        )
    }

    pub fn is_scroll(self) -> bool {
        matches!(
            self,
            Trigger::WheelScrollDown
                | Trigger::WheelScrollUp
                | Trigger::WheelScrollLeft
                | Trigger::WheelScrollRight
                | Trigger::TouchpadScrollDown
                | Trigger::TouchpadScrollUp
                | Trigger::TouchpadScrollLeft
                | Trigger::TouchpadScrollRight
        )
    }
}

impl Key {
    /// Whether the two keys are triggered by the same key press.
    ///
    /// Two different keybinds can be triggered by the same key press. For example, a modifier key
    /// can be spelled as the modifier itself (`Alt`) or as its keysym (`Alt_L`).
    pub fn conflicts_with(&self, other: &Self) -> bool {
        // The trigger and the modifiers match exactly.
        //
        // All non-modifier triggers fall into this category.
        if *self == *other {
            return true;
        }

        // Modifiers include the trigger's implied modifier, so differing modifiers can never be
        // triggered by the same key press.
        if self.modifiers != other.modifiers {
            return false;
        }

        // Generic-modifier-only binds are press-order-independent, so only their modifier set
        // (which already includes the trigger implied modifier) has to match.
        (self.trigger.is_generic_modifier() && other.trigger.is_modifier())
            || (self.trigger.is_modifier() && other.trigger.is_generic_modifier())
    }
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct Modifiers : u8 {
        const CTRL = 1;
        const SHIFT = 1 << 1;
        const ALT = 1 << 2;
        const SUPER = 1 << 3;
        const ISO_LEVEL3_SHIFT = 1 << 4;
        const ISO_LEVEL5_SHIFT = 1 << 5;
        const COMPOSITOR = 1 << 6;
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct SwitchBinds {
    
    pub lid_open: Option<SwitchAction>,
    
    pub lid_close: Option<SwitchAction>,
    
    pub tablet_mode_on: Option<SwitchAction>,
    
    pub tablet_mode_off: Option<SwitchAction>,
}

impl MergeWith<SwitchBinds> for SwitchBinds {
    fn merge_with(&mut self, part: &SwitchBinds) {
        merge_clone_opt!(
            (self, part),
            lid_open,
            lid_close,
            tablet_mode_on,
            tablet_mode_off,
        );
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SwitchAction {
    
    pub spawn: Vec<String>,
}

// Remember to add new actions to the CLI enum too.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Quit( bool),
    ChangeVt( u8),
    Suspend,
    PowerOffMonitors,
    PowerOnMonitors,
    ToggleDebugTint,
    DebugToggleOpaqueRegions,
    DebugToggleDamage,
    ToggleTouchpad,
    Spawn( Vec<String>),
    SpawnSh( String),
    Emit(String),
    DoScreenTransition( Option<u16>),
    
    ConfirmScreenshot {
        write_to_disk: bool,
    },
    
    CancelScreenshot,
    
    ScreenshotTogglePointer,
    Screenshot(
         bool,
        // Path; not settable from knuffel
        Option<String>,
    ),
    ScreenshotScreen(
         bool,
         bool,
        // Path; not settable from knuffel
        Option<String>,
    ),
    ScreenshotWindow(
         bool,
         bool,
        // Path; not settable from knuffel
        Option<String>,
    ),
    
    ScreenshotWindowById {
        id: u64,
        write_to_disk: bool,
        show_pointer: bool,
        path: Option<String>,
    },
    ToggleKeyboardShortcutsInhibit,
    CloseWindow,
    
    CloseWindowById(u64),
    FullscreenWindow,
    
    FullscreenWindowById(u64),
    ToggleWindowedFullscreen,
    
    ToggleWindowedFullscreenById(u64),
    SetWindowFullscreen,
    
    SetWindowFullscreenById(u64),
    UnsetWindowFullscreen,
    
    UnsetWindowFullscreenById(u64),
    SetWindowMaximizedToEdges,
    
    SetWindowMaximizedToEdgesById(u64),
    UnsetWindowMaximizedToEdges,
    
    UnsetWindowMaximizedToEdgesById(u64),
    SetWindowedFullscreen,
    
    SetWindowedFullscreenById(u64),
    UnsetWindowedFullscreen,
    
    UnsetWindowedFullscreenById(u64),
    
    FocusWindow(u64),
    FocusWindowInColumn( u8),
    FocusWindowPrevious,
    FocusColumnLeft,
    
    FocusColumnLeftUnderMouse,
    FocusColumnRight,
    
    FocusColumnRightUnderMouse,
    FocusColumnFirst,
    FocusColumnLast,
    FocusColumnRightOrFirst,
    FocusColumnLeftOrLast,
    FocusColumn( usize),
    FocusWindowOrMonitorUp,
    FocusWindowOrMonitorDown,
    FocusColumnOrMonitorLeft,
    FocusColumnOrMonitorRight,
    FocusWindowDown,
    FocusWindowUp,
    FocusWindowDownOrColumnLeft,
    FocusWindowDownOrColumnRight,
    FocusWindowUpOrColumnLeft,
    FocusWindowUpOrColumnRight,
    FocusWindowOrWorkspaceDown,
    FocusWindowOrWorkspaceUp,
    FocusWindowTop,
    FocusWindowBottom,
    FocusWindowDownOrTop,
    FocusWindowUpOrBottom,
    MoveColumnLeft,
    MoveColumnRight,
    MoveColumnToFirst,
    MoveColumnToLast,
    MoveColumnLeftOrToMonitorLeft,
    MoveColumnRightOrToMonitorRight,
    MoveColumnToIndex( usize),
    MoveWindowDown,
    MoveWindowUp,
    MoveWindowDownOrToWorkspaceDown,
    MoveWindowUpOrToWorkspaceUp,
    ConsumeOrExpelWindowLeft,
    
    ConsumeOrExpelWindowLeftById(u64),
    ConsumeOrExpelWindowRight,
    
    ConsumeOrExpelWindowRightById(u64),
    ConsumeWindowIntoColumn,
    ExpelWindowFromColumn,
    SwapWindowLeft,
    SwapWindowRight,
    ToggleColumnTabbedDisplay,
    FocusTab(usize),
    FocusLastTab,
    FocusTabNext,
    FocusTabPrev,
    MoveTabLeft,
    MoveTabRight,
    ToggleColumnTabLock,
    ToggleWindowTabPin,
    CloseOtherTabs,
    ExpelAllTabs,
    ConsumeAllIntoTabs,
    SetColumnDisplay( ColumnDisplay),
    CenterColumn,
    CenterWindow,
    
    CenterWindowById(u64),
    CenterVisibleColumns,
    FocusWorkspaceDown,
    
    FocusWorkspaceDownUnderMouse,
    FocusWorkspaceUp,
    
    FocusWorkspaceUpUnderMouse,
    FocusWorkspace( WorkspaceReference),
    FocusWorkspacePrevious,
    MoveWindowToWorkspaceDown( bool),
    MoveWindowToWorkspaceUp( bool),
    MoveWindowToWorkspace(
         WorkspaceReference,
         bool,
    ),
    
    MoveWindowToWorkspaceById {
        window_id: u64,
        reference: WorkspaceReference,
        focus: bool,
    },
    MoveColumnToWorkspaceDown( bool),
    MoveColumnToWorkspaceUp( bool),
    MoveColumnToWorkspace(
         WorkspaceReference,
         bool,
    ),
    MoveWorkspaceDown,
    MoveWorkspaceUp,
    MoveWorkspaceToIndex( usize),
    
    MoveWorkspaceToIndexByRef {
        new_idx: usize,
        reference: WorkspaceReference,
    },
    
    MoveWorkspaceToMonitorByRef {
        output_name: String,
        reference: WorkspaceReference,
    },
    MoveWorkspaceToMonitor( String),
    SetWorkspaceName( String),
    
    SetWorkspaceNameByRef {
        name: String,
        reference: WorkspaceReference,
    },
    UnsetWorkspaceName,
    
    UnsetWorkSpaceNameByRef( WorkspaceReference),
    FocusMonitorLeft,
    FocusMonitorRight,
    FocusMonitorDown,
    FocusMonitorUp,
    FocusMonitorPrevious,
    FocusMonitorNext,
    FocusMonitor( String),
    MoveWindowToMonitorLeft,
    MoveWindowToMonitorRight,
    MoveWindowToMonitorDown,
    MoveWindowToMonitorUp,
    MoveWindowToMonitorPrevious,
    MoveWindowToMonitorNext,
    MoveWindowToMonitor( String),
    
    MoveWindowToMonitorById {
        id: u64,
        output: String,
    },
    MoveColumnToMonitorLeft,
    MoveColumnToMonitorRight,
    MoveColumnToMonitorDown,
    MoveColumnToMonitorUp,
    MoveColumnToMonitorPrevious,
    MoveColumnToMonitorNext,
    MoveColumnToMonitor( String),
    SetWindowWidth( SizeChange),
    
    SetWindowWidthById {
        id: u64,
        change: SizeChange,
    },
    SetWindowHeight( SizeChange),
    
    SetWindowHeightById {
        id: u64,
        change: SizeChange,
    },
    ResetWindowHeight,
    
    ResetWindowHeightById(u64),
    SwitchPresetColumnWidth,
    SwitchPresetColumnWidthBack,
    SwitchPresetWindowWidth,
    SwitchPresetWindowWidthBack,
    
    SwitchPresetWindowWidthById(u64),
    
    SwitchPresetWindowWidthBackById(u64),
    SwitchPresetWindowHeight,
    SwitchPresetWindowHeightBack,
    
    SwitchPresetWindowHeightById(u64),
    
    SwitchPresetWindowHeightBackById(u64),
    MaximizeColumn,
    MaximizeWindowToEdges,
    
    MaximizeWindowToEdgesById(u64),
    SetColumnWidth( SizeChange),
    ExpandColumnToAvailableWidth,
    SwitchLayout( LayoutSwitchTarget),
    ShowHotkeyOverlay,
    MoveWorkspaceToMonitorLeft,
    MoveWorkspaceToMonitorRight,
    MoveWorkspaceToMonitorDown,
    MoveWorkspaceToMonitorUp,
    MoveWorkspaceToMonitorPrevious,
    MoveWorkspaceToMonitorNext,
    ToggleWindowFloating,
    
    ToggleWindowFloatingById(u64),
    MoveWindowToFloating,
    
    MoveWindowToFloatingById(u64),
    MoveWindowToTiling,
    
    MoveWindowToTilingById(u64),
    FocusFloating,
    FocusTiling,
    SwitchFocusBetweenFloatingAndTiling,
    
    MoveFloatingWindowById {
        id: Option<u64>,
        x: PositionChange,
        y: PositionChange,
    },
    ToggleWindowRuleOpacity,
    
    ToggleWindowRuleOpacityById(u64),
    SetDynamicCastWindow,
    
    SetDynamicCastWindowById(u64),
    SetDynamicCastMonitor( Option<String>),
    ClearDynamicCastTarget,
    
    StopCast(u64),
    ToggleOverview,
    OpenOverview,
    CloseOverview,
    
    ToggleWindowUrgent(u64),
    
    SetWindowUrgent(u64),
    
    UnsetWindowUrgent(u64),
    
    LoadConfigFile( Option<String>),
    
    MruAdvance {
        direction: MruDirection,
        scope: Option<MruScope>,
        filter: Option<MruFilter>,
    },
    
    MruConfirm,
    
    MruCancel,
    
    MruCloseCurrentWindow,
    
    MruFirst,
    
    MruLast,
    
    MruSetScope(MruScope),
    
    MruCycleScope,
    
    GlobalShortcutActivateAction(u32),
    
    GlobalShortcutDeactivateAction(u32),

    ToggleWindowSticky(Option<u64>),
    SetWindowSticky { id: Option<u64>, sticky: bool },
    ToggleWindowAboveFullscreen(Option<u64>),
    ToggleScratchpad(String),
    MoveWindowToScratchpad { id: Option<u64>, name: String },
    SetWorkspaceLayout {
        mode: sauce_compositor_ipc::WorkspaceLayoutMode,
        reference: Option<WorkspaceReference>,
    },
    CycleWorkspaceLayout(Option<WorkspaceReference>),
    MinimizeWindow {
        id: Option<u64>,
        target_rect: Option<sauce_compositor_ipc::Rect>,
    },
    UnminimizeWindow {
        id: u64,
        origin_rect: Option<sauce_compositor_ipc::Rect>,
    },
    ToggleDwt,
    SetDwt(bool),
    SetGamingMode(Option<bool>),

    TestAction,
}

impl From<sauce_compositor_ipc::Action> for Action {
    fn from(value: sauce_compositor_ipc::Action) -> Self {
        match value {
            sauce_compositor_ipc::Action::Quit { skip_confirmation } => Self::Quit(skip_confirmation),
            sauce_compositor_ipc::Action::ChangeVt { vt } => Self::ChangeVt(vt),
            sauce_compositor_ipc::Action::PowerOffMonitors {} => Self::PowerOffMonitors,
            sauce_compositor_ipc::Action::PowerOnMonitors {} => Self::PowerOnMonitors,
            sauce_compositor_ipc::Action::Spawn { command } => Self::Spawn(command),
            sauce_compositor_ipc::Action::SpawnSh { command } => Self::SpawnSh(command),
            sauce_compositor_ipc::Action::DoScreenTransition { delay_ms } => Self::DoScreenTransition(delay_ms),
            sauce_compositor_ipc::Action::Screenshot { show_pointer, path } => {
                Self::Screenshot(show_pointer, path)
            }
            sauce_compositor_ipc::Action::ScreenshotScreen {
                write_to_disk,
                show_pointer,
                path,
            } => Self::ScreenshotScreen(write_to_disk, show_pointer, path),
            sauce_compositor_ipc::Action::ScreenshotWindow {
                id: None,
                write_to_disk,
                show_pointer,
                path,
            } => Self::ScreenshotWindow(write_to_disk, show_pointer, path),
            sauce_compositor_ipc::Action::ScreenshotWindow {
                id: Some(id),
                write_to_disk,
                show_pointer,
                path,
            } => Self::ScreenshotWindowById {
                id,
                write_to_disk,
                show_pointer,
                path,
            },
            sauce_compositor_ipc::Action::ToggleKeyboardShortcutsInhibit {} => {
                Self::ToggleKeyboardShortcutsInhibit
            }
            sauce_compositor_ipc::Action::CloseWindow { id: None } => Self::CloseWindow,
            sauce_compositor_ipc::Action::CloseWindow { id: Some(id) } => Self::CloseWindowById(id),
            sauce_compositor_ipc::Action::FullscreenWindow { id: None } => Self::FullscreenWindow,
            sauce_compositor_ipc::Action::FullscreenWindow { id: Some(id) } => Self::FullscreenWindowById(id),
            sauce_compositor_ipc::Action::ToggleWindowedFullscreen { id: None } => {
                Self::ToggleWindowedFullscreen
            }
            sauce_compositor_ipc::Action::ToggleWindowedFullscreen { id: Some(id) } => {
                Self::ToggleWindowedFullscreenById(id)
            }
            sauce_compositor_ipc::Action::SetWindowFullscreen { id: None } => Self::SetWindowFullscreen,
            sauce_compositor_ipc::Action::SetWindowFullscreen { id: Some(id) } => {
                Self::SetWindowFullscreenById(id)
            }
            sauce_compositor_ipc::Action::UnsetWindowFullscreen { id: None } => Self::UnsetWindowFullscreen,
            sauce_compositor_ipc::Action::UnsetWindowFullscreen { id: Some(id) } => {
                Self::UnsetWindowFullscreenById(id)
            }
            sauce_compositor_ipc::Action::SetWindowMaximizedToEdges { id: None } => {
                Self::SetWindowMaximizedToEdges
            }
            sauce_compositor_ipc::Action::SetWindowMaximizedToEdges { id: Some(id) } => {
                Self::SetWindowMaximizedToEdgesById(id)
            }
            sauce_compositor_ipc::Action::UnsetWindowMaximizedToEdges { id: None } => {
                Self::UnsetWindowMaximizedToEdges
            }
            sauce_compositor_ipc::Action::UnsetWindowMaximizedToEdges { id: Some(id) } => {
                Self::UnsetWindowMaximizedToEdgesById(id)
            }
            sauce_compositor_ipc::Action::SetWindowedFullscreen { id: None } => Self::SetWindowedFullscreen,
            sauce_compositor_ipc::Action::SetWindowedFullscreen { id: Some(id) } => {
                Self::SetWindowedFullscreenById(id)
            }
            sauce_compositor_ipc::Action::UnsetWindowedFullscreen { id: None } => Self::UnsetWindowedFullscreen,
            sauce_compositor_ipc::Action::UnsetWindowedFullscreen { id: Some(id) } => {
                Self::UnsetWindowedFullscreenById(id)
            }
            sauce_compositor_ipc::Action::FocusWindow { id } => Self::FocusWindow(id),
            sauce_compositor_ipc::Action::FocusWindowInColumn { index } => Self::FocusWindowInColumn(index),
            sauce_compositor_ipc::Action::FocusWindowPrevious {} => Self::FocusWindowPrevious,
            sauce_compositor_ipc::Action::FocusColumnLeft {} => Self::FocusColumnLeft,
            sauce_compositor_ipc::Action::FocusColumnRight {} => Self::FocusColumnRight,
            sauce_compositor_ipc::Action::FocusColumnFirst {} => Self::FocusColumnFirst,
            sauce_compositor_ipc::Action::FocusColumnLast {} => Self::FocusColumnLast,
            sauce_compositor_ipc::Action::FocusColumnRightOrFirst {} => Self::FocusColumnRightOrFirst,
            sauce_compositor_ipc::Action::FocusColumnLeftOrLast {} => Self::FocusColumnLeftOrLast,
            sauce_compositor_ipc::Action::FocusColumn { index } => Self::FocusColumn(index),
            sauce_compositor_ipc::Action::FocusWindowOrMonitorUp {} => Self::FocusWindowOrMonitorUp,
            sauce_compositor_ipc::Action::FocusWindowOrMonitorDown {} => Self::FocusWindowOrMonitorDown,
            sauce_compositor_ipc::Action::FocusColumnOrMonitorLeft {} => Self::FocusColumnOrMonitorLeft,
            sauce_compositor_ipc::Action::FocusColumnOrMonitorRight {} => Self::FocusColumnOrMonitorRight,
            sauce_compositor_ipc::Action::FocusWindowDown {} => Self::FocusWindowDown,
            sauce_compositor_ipc::Action::FocusWindowUp {} => Self::FocusWindowUp,
            sauce_compositor_ipc::Action::FocusWindowDownOrColumnLeft {} => Self::FocusWindowDownOrColumnLeft,
            sauce_compositor_ipc::Action::FocusWindowDownOrColumnRight {} => Self::FocusWindowDownOrColumnRight,
            sauce_compositor_ipc::Action::FocusWindowUpOrColumnLeft {} => Self::FocusWindowUpOrColumnLeft,
            sauce_compositor_ipc::Action::FocusWindowUpOrColumnRight {} => Self::FocusWindowUpOrColumnRight,
            sauce_compositor_ipc::Action::FocusWindowOrWorkspaceDown {} => Self::FocusWindowOrWorkspaceDown,
            sauce_compositor_ipc::Action::FocusWindowOrWorkspaceUp {} => Self::FocusWindowOrWorkspaceUp,
            sauce_compositor_ipc::Action::FocusWindowTop {} => Self::FocusWindowTop,
            sauce_compositor_ipc::Action::FocusWindowBottom {} => Self::FocusWindowBottom,
            sauce_compositor_ipc::Action::FocusWindowDownOrTop {} => Self::FocusWindowDownOrTop,
            sauce_compositor_ipc::Action::FocusWindowUpOrBottom {} => Self::FocusWindowUpOrBottom,
            sauce_compositor_ipc::Action::MoveColumnLeft {} => Self::MoveColumnLeft,
            sauce_compositor_ipc::Action::MoveColumnRight {} => Self::MoveColumnRight,
            sauce_compositor_ipc::Action::MoveColumnToFirst {} => Self::MoveColumnToFirst,
            sauce_compositor_ipc::Action::MoveColumnToLast {} => Self::MoveColumnToLast,
            sauce_compositor_ipc::Action::MoveColumnToIndex { index } => Self::MoveColumnToIndex(index),
            sauce_compositor_ipc::Action::MoveColumnLeftOrToMonitorLeft {} => {
                Self::MoveColumnLeftOrToMonitorLeft
            }
            sauce_compositor_ipc::Action::MoveColumnRightOrToMonitorRight {} => {
                Self::MoveColumnRightOrToMonitorRight
            }
            sauce_compositor_ipc::Action::MoveWindowDown {} => Self::MoveWindowDown,
            sauce_compositor_ipc::Action::MoveWindowUp {} => Self::MoveWindowUp,
            sauce_compositor_ipc::Action::MoveWindowDownOrToWorkspaceDown {} => {
                Self::MoveWindowDownOrToWorkspaceDown
            }
            sauce_compositor_ipc::Action::MoveWindowUpOrToWorkspaceUp {} => Self::MoveWindowUpOrToWorkspaceUp,
            sauce_compositor_ipc::Action::ConsumeOrExpelWindowLeft { id: None } => {
                Self::ConsumeOrExpelWindowLeft
            }
            sauce_compositor_ipc::Action::ConsumeOrExpelWindowLeft { id: Some(id) } => {
                Self::ConsumeOrExpelWindowLeftById(id)
            }
            sauce_compositor_ipc::Action::ConsumeOrExpelWindowRight { id: None } => {
                Self::ConsumeOrExpelWindowRight
            }
            sauce_compositor_ipc::Action::ConsumeOrExpelWindowRight { id: Some(id) } => {
                Self::ConsumeOrExpelWindowRightById(id)
            }
            sauce_compositor_ipc::Action::ConsumeWindowIntoColumn {} => Self::ConsumeWindowIntoColumn,
            sauce_compositor_ipc::Action::ExpelWindowFromColumn {} => Self::ExpelWindowFromColumn,
            sauce_compositor_ipc::Action::SwapWindowRight {} => Self::SwapWindowRight,
            sauce_compositor_ipc::Action::SwapWindowLeft {} => Self::SwapWindowLeft,
            sauce_compositor_ipc::Action::ToggleColumnTabbedDisplay {} => Self::ToggleColumnTabbedDisplay,
            sauce_compositor_ipc::Action::FocusTab { index } => Self::FocusTab(index),
            sauce_compositor_ipc::Action::FocusLastTab {} => Self::FocusLastTab,
            sauce_compositor_ipc::Action::FocusTabNext {} => Self::FocusTabNext,
            sauce_compositor_ipc::Action::FocusTabPrev {} => Self::FocusTabPrev,
            sauce_compositor_ipc::Action::MoveTabLeft {} => Self::MoveTabLeft,
            sauce_compositor_ipc::Action::MoveTabRight {} => Self::MoveTabRight,
            sauce_compositor_ipc::Action::ToggleColumnTabLock {} => Self::ToggleColumnTabLock,
            sauce_compositor_ipc::Action::ToggleWindowTabPin {} => Self::ToggleWindowTabPin,
            sauce_compositor_ipc::Action::CloseOtherTabs {} => Self::CloseOtherTabs,
            sauce_compositor_ipc::Action::ExpelAllTabs {} => Self::ExpelAllTabs,
            sauce_compositor_ipc::Action::ConsumeAllIntoTabs {} => Self::ConsumeAllIntoTabs,
            sauce_compositor_ipc::Action::SetColumnDisplay { display } => Self::SetColumnDisplay(display),
            sauce_compositor_ipc::Action::CenterColumn {} => Self::CenterColumn,
            sauce_compositor_ipc::Action::CenterWindow { id: None } => Self::CenterWindow,
            sauce_compositor_ipc::Action::CenterWindow { id: Some(id) } => Self::CenterWindowById(id),
            sauce_compositor_ipc::Action::CenterVisibleColumns {} => Self::CenterVisibleColumns,
            sauce_compositor_ipc::Action::FocusWorkspaceDown {} => Self::FocusWorkspaceDown,
            sauce_compositor_ipc::Action::FocusWorkspaceUp {} => Self::FocusWorkspaceUp,
            sauce_compositor_ipc::Action::FocusWorkspace { reference } => {
                Self::FocusWorkspace(WorkspaceReference::from(reference))
            }
            sauce_compositor_ipc::Action::FocusWorkspacePrevious {} => Self::FocusWorkspacePrevious,
            sauce_compositor_ipc::Action::MoveWindowToWorkspaceDown { focus } => {
                Self::MoveWindowToWorkspaceDown(focus)
            }
            sauce_compositor_ipc::Action::MoveWindowToWorkspaceUp { focus } => {
                Self::MoveWindowToWorkspaceUp(focus)
            }
            sauce_compositor_ipc::Action::MoveWindowToWorkspace {
                window_id: None,
                reference,
                focus,
            } => Self::MoveWindowToWorkspace(WorkspaceReference::from(reference), focus),
            sauce_compositor_ipc::Action::MoveWindowToWorkspace {
                window_id: Some(window_id),
                reference,
                focus,
            } => Self::MoveWindowToWorkspaceById {
                window_id,
                reference: WorkspaceReference::from(reference),
                focus,
            },
            sauce_compositor_ipc::Action::MoveColumnToWorkspaceDown { focus } => {
                Self::MoveColumnToWorkspaceDown(focus)
            }
            sauce_compositor_ipc::Action::MoveColumnToWorkspaceUp { focus } => {
                Self::MoveColumnToWorkspaceUp(focus)
            }
            sauce_compositor_ipc::Action::MoveColumnToWorkspace { reference, focus } => {
                Self::MoveColumnToWorkspace(WorkspaceReference::from(reference), focus)
            }
            sauce_compositor_ipc::Action::MoveWorkspaceDown {} => Self::MoveWorkspaceDown,
            sauce_compositor_ipc::Action::MoveWorkspaceUp {} => Self::MoveWorkspaceUp,
            sauce_compositor_ipc::Action::SetWorkspaceName {
                name,
                workspace: None,
            } => Self::SetWorkspaceName(name),
            sauce_compositor_ipc::Action::SetWorkspaceName {
                name,
                workspace: Some(reference),
            } => Self::SetWorkspaceNameByRef {
                name,
                reference: WorkspaceReference::from(reference),
            },
            sauce_compositor_ipc::Action::UnsetWorkspaceName { reference: None } => Self::UnsetWorkspaceName,
            sauce_compositor_ipc::Action::UnsetWorkspaceName {
                reference: Some(reference),
            } => Self::UnsetWorkSpaceNameByRef(WorkspaceReference::from(reference)),
            sauce_compositor_ipc::Action::FocusMonitorLeft {} => Self::FocusMonitorLeft,
            sauce_compositor_ipc::Action::FocusMonitorRight {} => Self::FocusMonitorRight,
            sauce_compositor_ipc::Action::FocusMonitorDown {} => Self::FocusMonitorDown,
            sauce_compositor_ipc::Action::FocusMonitorUp {} => Self::FocusMonitorUp,
            sauce_compositor_ipc::Action::FocusMonitorPrevious {} => Self::FocusMonitorPrevious,
            sauce_compositor_ipc::Action::FocusMonitorNext {} => Self::FocusMonitorNext,
            sauce_compositor_ipc::Action::FocusMonitor { output } => Self::FocusMonitor(output),
            sauce_compositor_ipc::Action::MoveWindowToMonitorLeft {} => Self::MoveWindowToMonitorLeft,
            sauce_compositor_ipc::Action::MoveWindowToMonitorRight {} => Self::MoveWindowToMonitorRight,
            sauce_compositor_ipc::Action::MoveWindowToMonitorDown {} => Self::MoveWindowToMonitorDown,
            sauce_compositor_ipc::Action::MoveWindowToMonitorUp {} => Self::MoveWindowToMonitorUp,
            sauce_compositor_ipc::Action::MoveWindowToMonitorPrevious {} => Self::MoveWindowToMonitorPrevious,
            sauce_compositor_ipc::Action::MoveWindowToMonitorNext {} => Self::MoveWindowToMonitorNext,
            sauce_compositor_ipc::Action::MoveWindowToMonitor { id: None, output } => {
                Self::MoveWindowToMonitor(output)
            }
            sauce_compositor_ipc::Action::MoveWindowToMonitor {
                id: Some(id),
                output,
            } => Self::MoveWindowToMonitorById { id, output },
            sauce_compositor_ipc::Action::MoveColumnToMonitorLeft {} => Self::MoveColumnToMonitorLeft,
            sauce_compositor_ipc::Action::MoveColumnToMonitorRight {} => Self::MoveColumnToMonitorRight,
            sauce_compositor_ipc::Action::MoveColumnToMonitorDown {} => Self::MoveColumnToMonitorDown,
            sauce_compositor_ipc::Action::MoveColumnToMonitorUp {} => Self::MoveColumnToMonitorUp,
            sauce_compositor_ipc::Action::MoveColumnToMonitorPrevious {} => Self::MoveColumnToMonitorPrevious,
            sauce_compositor_ipc::Action::MoveColumnToMonitorNext {} => Self::MoveColumnToMonitorNext,
            sauce_compositor_ipc::Action::MoveColumnToMonitor { output } => Self::MoveColumnToMonitor(output),
            sauce_compositor_ipc::Action::SetWindowWidth { id: None, change } => Self::SetWindowWidth(change),
            sauce_compositor_ipc::Action::SetWindowWidth {
                id: Some(id),
                change,
            } => Self::SetWindowWidthById { id, change },
            sauce_compositor_ipc::Action::SetWindowHeight { id: None, change } => Self::SetWindowHeight(change),
            sauce_compositor_ipc::Action::SetWindowHeight {
                id: Some(id),
                change,
            } => Self::SetWindowHeightById { id, change },
            sauce_compositor_ipc::Action::ResetWindowHeight { id: None } => Self::ResetWindowHeight,
            sauce_compositor_ipc::Action::ResetWindowHeight { id: Some(id) } => Self::ResetWindowHeightById(id),
            sauce_compositor_ipc::Action::SwitchPresetColumnWidth {} => Self::SwitchPresetColumnWidth,
            sauce_compositor_ipc::Action::SwitchPresetColumnWidthBack {} => Self::SwitchPresetColumnWidthBack,
            sauce_compositor_ipc::Action::SwitchPresetWindowWidth { id: None } => Self::SwitchPresetWindowWidth,
            sauce_compositor_ipc::Action::SwitchPresetWindowWidthBack { id: None } => {
                Self::SwitchPresetWindowWidthBack
            }
            sauce_compositor_ipc::Action::SwitchPresetWindowWidth { id: Some(id) } => {
                Self::SwitchPresetWindowWidthById(id)
            }
            sauce_compositor_ipc::Action::SwitchPresetWindowWidthBack { id: Some(id) } => {
                Self::SwitchPresetWindowWidthBackById(id)
            }
            sauce_compositor_ipc::Action::SwitchPresetWindowHeight { id: None } => {
                Self::SwitchPresetWindowHeight
            }
            sauce_compositor_ipc::Action::SwitchPresetWindowHeightBack { id: None } => {
                Self::SwitchPresetWindowHeightBack
            }
            sauce_compositor_ipc::Action::SwitchPresetWindowHeight { id: Some(id) } => {
                Self::SwitchPresetWindowHeightById(id)
            }
            sauce_compositor_ipc::Action::SwitchPresetWindowHeightBack { id: Some(id) } => {
                Self::SwitchPresetWindowHeightBackById(id)
            }
            sauce_compositor_ipc::Action::MaximizeColumn {} => Self::MaximizeColumn,
            sauce_compositor_ipc::Action::MaximizeWindowToEdges { id: None } => Self::MaximizeWindowToEdges,
            sauce_compositor_ipc::Action::MaximizeWindowToEdges { id: Some(id) } => {
                Self::MaximizeWindowToEdgesById(id)
            }
            sauce_compositor_ipc::Action::SetColumnWidth { change } => Self::SetColumnWidth(change),
            sauce_compositor_ipc::Action::ExpandColumnToAvailableWidth {} => Self::ExpandColumnToAvailableWidth,
            sauce_compositor_ipc::Action::SwitchLayout { layout } => Self::SwitchLayout(layout),
            sauce_compositor_ipc::Action::ShowHotkeyOverlay {} => Self::ShowHotkeyOverlay,
            sauce_compositor_ipc::Action::MoveWorkspaceToMonitorLeft {} => Self::MoveWorkspaceToMonitorLeft,
            sauce_compositor_ipc::Action::MoveWorkspaceToMonitorRight {} => Self::MoveWorkspaceToMonitorRight,
            sauce_compositor_ipc::Action::MoveWorkspaceToMonitorDown {} => Self::MoveWorkspaceToMonitorDown,
            sauce_compositor_ipc::Action::MoveWorkspaceToMonitorUp {} => Self::MoveWorkspaceToMonitorUp,
            sauce_compositor_ipc::Action::MoveWorkspaceToMonitorPrevious {} => {
                Self::MoveWorkspaceToMonitorPrevious
            }
            sauce_compositor_ipc::Action::MoveWorkspaceToIndex {
                index,
                reference: Some(reference),
            } => Self::MoveWorkspaceToIndexByRef {
                new_idx: index,
                reference: WorkspaceReference::from(reference),
            },
            sauce_compositor_ipc::Action::MoveWorkspaceToIndex {
                index,
                reference: None,
            } => Self::MoveWorkspaceToIndex(index),
            sauce_compositor_ipc::Action::MoveWorkspaceToMonitor {
                output,
                reference: Some(reference),
            } => Self::MoveWorkspaceToMonitorByRef {
                output_name: output,
                reference: WorkspaceReference::from(reference),
            },
            sauce_compositor_ipc::Action::MoveWorkspaceToMonitor {
                output,
                reference: None,
            } => Self::MoveWorkspaceToMonitor(output),
            sauce_compositor_ipc::Action::MoveWorkspaceToMonitorNext {} => Self::MoveWorkspaceToMonitorNext,
            sauce_compositor_ipc::Action::ToggleDebugTint {} => Self::ToggleDebugTint,
            sauce_compositor_ipc::Action::DebugToggleOpaqueRegions {} => Self::DebugToggleOpaqueRegions,
            sauce_compositor_ipc::Action::DebugToggleDamage {} => Self::DebugToggleDamage,
            sauce_compositor_ipc::Action::ToggleTouchpad {} => Self::ToggleTouchpad,
            sauce_compositor_ipc::Action::ToggleWindowFloating { id: None } => Self::ToggleWindowFloating,
            sauce_compositor_ipc::Action::ToggleWindowFloating { id: Some(id) } => {
                Self::ToggleWindowFloatingById(id)
            }
            sauce_compositor_ipc::Action::MoveWindowToFloating { id: None } => Self::MoveWindowToFloating,
            sauce_compositor_ipc::Action::MoveWindowToFloating { id: Some(id) } => {
                Self::MoveWindowToFloatingById(id)
            }
            sauce_compositor_ipc::Action::MoveWindowToTiling { id: None } => Self::MoveWindowToTiling,
            sauce_compositor_ipc::Action::MoveWindowToTiling { id: Some(id) } => {
                Self::MoveWindowToTilingById(id)
            }
            sauce_compositor_ipc::Action::FocusFloating {} => Self::FocusFloating,
            sauce_compositor_ipc::Action::FocusTiling {} => Self::FocusTiling,
            sauce_compositor_ipc::Action::SwitchFocusBetweenFloatingAndTiling {} => {
                Self::SwitchFocusBetweenFloatingAndTiling
            }
            sauce_compositor_ipc::Action::MoveFloatingWindow { id, x, y } => {
                Self::MoveFloatingWindowById { id, x, y }
            }
            sauce_compositor_ipc::Action::ToggleWindowRuleOpacity { id: None } => Self::ToggleWindowRuleOpacity,
            sauce_compositor_ipc::Action::ToggleWindowRuleOpacity { id: Some(id) } => {
                Self::ToggleWindowRuleOpacityById(id)
            }
            sauce_compositor_ipc::Action::SetDynamicCastWindow { id: None } => Self::SetDynamicCastWindow,
            sauce_compositor_ipc::Action::SetDynamicCastWindow { id: Some(id) } => {
                Self::SetDynamicCastWindowById(id)
            }
            sauce_compositor_ipc::Action::SetDynamicCastMonitor { output } => {
                Self::SetDynamicCastMonitor(output)
            }
            sauce_compositor_ipc::Action::ClearDynamicCastTarget {} => Self::ClearDynamicCastTarget,
            sauce_compositor_ipc::Action::StopCast { session_id } => Self::StopCast(session_id),
            sauce_compositor_ipc::Action::ToggleOverview {} => Self::ToggleOverview,
            sauce_compositor_ipc::Action::OpenOverview {} => Self::OpenOverview,
            sauce_compositor_ipc::Action::CloseOverview {} => Self::CloseOverview,
            sauce_compositor_ipc::Action::ToggleWindowUrgent { id } => Self::ToggleWindowUrgent(id),
            sauce_compositor_ipc::Action::SetWindowUrgent { id } => Self::SetWindowUrgent(id),
            sauce_compositor_ipc::Action::UnsetWindowUrgent { id } => Self::UnsetWindowUrgent(id),
            sauce_compositor_ipc::Action::LoadConfigFile { path } => Self::LoadConfigFile(path),
            sauce_compositor_ipc::Action::ToggleWindowSticky { id } => Self::ToggleWindowSticky(id),
            sauce_compositor_ipc::Action::SetWindowSticky { id, sticky } => {
                Self::SetWindowSticky { id, sticky }
            }
            sauce_compositor_ipc::Action::ToggleWindowAboveFullscreen { id } => {
                Self::ToggleWindowAboveFullscreen(id)
            }
            sauce_compositor_ipc::Action::ToggleScratchpad { name } => Self::ToggleScratchpad(name),
            sauce_compositor_ipc::Action::MoveWindowToScratchpad { id, name } => {
                Self::MoveWindowToScratchpad { id, name }
            }
            sauce_compositor_ipc::Action::SetWorkspaceLayout { mode, reference } => {
                Self::SetWorkspaceLayout {
                    mode,
                    reference: reference.map(WorkspaceReference::from),
                }
            }
            sauce_compositor_ipc::Action::CycleWorkspaceLayout { reference } => {
                Self::CycleWorkspaceLayout(reference.map(WorkspaceReference::from))
            }
            sauce_compositor_ipc::Action::MinimizeWindow { id, target_rect } => {
                Self::MinimizeWindow { id, target_rect }
            }
            sauce_compositor_ipc::Action::UnminimizeWindow { id, origin_rect } => {
                Self::UnminimizeWindow { id, origin_rect }
            }
            sauce_compositor_ipc::Action::ToggleDwt {} => Self::ToggleDwt,
            sauce_compositor_ipc::Action::SetDwt { enabled } => Self::SetDwt(enabled),
            sauce_compositor_ipc::Action::SetGamingMode { enabled } => Self::SetGamingMode(enabled),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum WorkspaceReference {
    Id(u64),
    Index(u8),
    Name(String),
}

impl From<WorkspaceReferenceArg> for WorkspaceReference {
    fn from(reference: WorkspaceReferenceArg) -> WorkspaceReference {
        match reference {
            WorkspaceReferenceArg::Id(id) => Self::Id(id),
            WorkspaceReferenceArg::Index(i) => Self::Index(i),
            WorkspaceReferenceArg::Name(n) => Self::Name(n),
        }
    }
}







impl FromStr for Key {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.contains('\0') {
            return Err(format!("invalid key with a null byte: {s:?}"));
        }

        let mut written_modifiers: Vec<(Modifiers, &str)> = Vec::new();

        let mut split = s.split('+');
        let key = split.next_back().unwrap();

        for part in split {
            let part = part.trim();
            let modifier = if part.eq_ignore_ascii_case("mod") {
                Modifiers::COMPOSITOR
            } else if part.eq_ignore_ascii_case("ctrl") || part.eq_ignore_ascii_case("control") {
                Modifiers::CTRL
            } else if part.eq_ignore_ascii_case("shift") {
                Modifiers::SHIFT
            } else if part.eq_ignore_ascii_case("alt") {
                Modifiers::ALT
            } else if part.eq_ignore_ascii_case("super") || part.eq_ignore_ascii_case("win") {
                Modifiers::SUPER
            } else if part.eq_ignore_ascii_case("iso_level3_shift")
                || part.eq_ignore_ascii_case("mod5")
            {
                Modifiers::ISO_LEVEL3_SHIFT
            } else if part.eq_ignore_ascii_case("iso_level5_shift")
                || part.eq_ignore_ascii_case("mod3")
            {
                Modifiers::ISO_LEVEL5_SHIFT
            } else {
                return Err(format!("invalid modifier: {part}"));
            };

            written_modifiers.push((modifier, part));
        }

        let trigger = if key.eq_ignore_ascii_case("MouseLeft") {
            Trigger::MouseLeft
        } else if key.eq_ignore_ascii_case("MouseRight") {
            Trigger::MouseRight
        } else if key.eq_ignore_ascii_case("MouseMiddle") {
            Trigger::MouseMiddle
        } else if key.eq_ignore_ascii_case("MouseBack") {
            Trigger::MouseBack
        } else if key.eq_ignore_ascii_case("MouseForward") {
            Trigger::MouseForward
        } else if key.eq_ignore_ascii_case("WheelScrollDown") {
            Trigger::WheelScrollDown
        } else if key.eq_ignore_ascii_case("WheelScrollUp") {
            Trigger::WheelScrollUp
        } else if key.eq_ignore_ascii_case("WheelScrollLeft") {
            Trigger::WheelScrollLeft
        } else if key.eq_ignore_ascii_case("WheelScrollRight") {
            Trigger::WheelScrollRight
        } else if key.eq_ignore_ascii_case("TouchpadScrollDown") {
            Trigger::TouchpadScrollDown
        } else if key.eq_ignore_ascii_case("TouchpadScrollUp") {
            Trigger::TouchpadScrollUp
        } else if key.eq_ignore_ascii_case("TouchpadScrollLeft") {
            Trigger::TouchpadScrollLeft
        } else if key.eq_ignore_ascii_case("TouchpadScrollRight") {
            Trigger::TouchpadScrollRight
        } else if key.eq_ignore_ascii_case("TabletStylusButton1") {
            Trigger::TabletStylusButton1
        } else if key.eq_ignore_ascii_case("TabletStylusButton2") {
            Trigger::TabletStylusButton2
        } else if key.eq_ignore_ascii_case("TabletStylusButton3") {
            Trigger::TabletStylusButton3
        } else if key.eq_ignore_ascii_case("Mod") {
            Trigger::CompositorMod
        } else if key.eq_ignore_ascii_case("Ctrl") || key.eq_ignore_ascii_case("Control") {
            Trigger::Modifier(ModKey::Ctrl)
        } else if key.eq_ignore_ascii_case("Shift") {
            Trigger::Modifier(ModKey::Shift)
        } else if key.eq_ignore_ascii_case("Alt") {
            Trigger::Modifier(ModKey::Alt)
        } else if key.eq_ignore_ascii_case("Super") || key.eq_ignore_ascii_case("Win") {
            Trigger::Modifier(ModKey::Super)
        } else if key.eq_ignore_ascii_case("ISO_Level3_Shift") || key.eq_ignore_ascii_case("Mod5") {
            Trigger::Modifier(ModKey::IsoLevel3Shift)
        } else if key.eq_ignore_ascii_case("ISO_Level5_Shift") || key.eq_ignore_ascii_case("Mod3") {
            Trigger::Modifier(ModKey::IsoLevel5Shift)
        } else {
            let mut keysym = keysym_from_name(key, KEYSYM_CASE_INSENSITIVE);

            let with_xf86;
            let mut final_key = key;
            if keysym.raw() == KEY_NoSymbol {
                // If the key didn't match, try it with an XF86 prefix.
                // This way, you can write e.g. AudioMute instead of XF86AudioMute.
                //
                // This is actually needed for the xdg-desktop-portal-gnome implementation of the
                // GlobalShortcuts portal, as it will request non-XF86-prefixed names. Mutter then
                // does this same exact prefixing:
                // https://gitlab.gnome.org/GNOME/mutter/-/blob/b48811767189fb5446bd1b831e98271a21866e09/src/core/meta-accel-parse.c#L302-311
                with_xf86 = format!("XF86{key}");
                keysym = keysym_from_name(&with_xf86, KEYSYM_CASE_INSENSITIVE);
                if keysym.raw() != KEY_NoSymbol {
                    final_key = &with_xf86;
                }
            }

            // The keyboard event handling code can receive either
            // XF86ScreenSaver or XF86Screensaver, because there is no
            // case mapping defined between these keysyms. If we just
            // use the case-insensitive version of keysym_from_name it
            // is not possible to bind the uppercase version, because the
            // case-insensitive match prefers the lowercase version when
            // there is a choice.
            //
            // Therefore, when we match this key with the initial
            // case-insensitive match we try a further case-sensitive match
            // (so that either key can be bound). If that fails, we change
            // to the uppercase version because:
            //
            // - A comment in xkb_keysym_from_name (in libxkbcommon) tells us that the uppercase
            //   version is the "best" of the two. [0]
            // - The xkbcommon crate only has a constant for ScreenSaver. [1]
            //
            // [0]: https://github.com/xkbcommon/libxkbcommon/blob/45a118d5325b051343b4b174f60c1434196fa7d4/src/keysym.c#L276
            // [1]: https://docs.rs/xkbcommon/latest/xkbcommon/xkb/keysyms/index.html#:~:text=KEY%5FXF86ScreenSaver
            //
            // See https://github.com/niri-wm/niri/issues/1969
            if keysym == Keysym::XF86_Screensaver {
                keysym = keysym_from_name(final_key, KEYSYM_NO_FLAGS);
                if keysym.raw() == KEY_NoSymbol {
                    keysym = Keysym::XF86_ScreenSaver;
                }
            }
            if keysym.raw() == KEY_NoSymbol {
                return Err(format!("invalid key: {key}"));
            }
            Trigger::Keysym(keysym)
        };

        let mut modifiers = trigger.implied_modifier();
        for (modifier, spelling) in written_modifiers {
            if modifiers.contains(modifier) {
                warn!("redundant modifier `{spelling}` in keybind `{s}`");
            }

            modifiers |= modifier;
        }

        Ok(Key { trigger, modifiers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_xf86_screensaver() {
        assert_eq!(
            "XF86ScreenSaver".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::XF86_ScreenSaver),
                modifiers: Modifiers::empty(),
            },
        );
        assert_eq!(
            "XF86Screensaver".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::XF86_Screensaver),
                modifiers: Modifiers::empty(),
            }
        );
        assert_eq!(
            "xf86screensaver".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::XF86_ScreenSaver),
                modifiers: Modifiers::empty(),
            }
        );

        // And now with the auto-prepended XF86 prefix.
        assert_eq!(
            "ScreenSaver".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::XF86_ScreenSaver),
                modifiers: Modifiers::empty(),
            },
        );
        assert_eq!(
            "Screensaver".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::XF86_Screensaver),
                modifiers: Modifiers::empty(),
            }
        );
        assert_eq!(
            "screensaver".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::XF86_ScreenSaver),
                modifiers: Modifiers::empty(),
            }
        );
    }

    #[test]
    fn parse_iso_level_shifts() {
        assert_eq!(
            "ISO_Level3_Shift+A".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::a),
                modifiers: Modifiers::ISO_LEVEL3_SHIFT
            },
        );
        assert_eq!(
            "Mod5+A".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::a),
                modifiers: Modifiers::ISO_LEVEL3_SHIFT
            },
        );

        assert_eq!(
            "ISO_Level5_Shift+A".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::a),
                modifiers: Modifiers::ISO_LEVEL5_SHIFT
            },
        );
        assert_eq!(
            "Mod3+A".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::a),
                modifiers: Modifiers::ISO_LEVEL5_SHIFT
            },
        );
    }

    #[test]
    fn parse_bare_modifier_spellings() {
        // Each modifier can be spelled with its canonical name or an alias. A bare modifier key
        // parses to `Trigger::Modifier`.
        for (text, modifier) in [
            ("Ctrl", ModKey::Ctrl),
            ("Control", ModKey::Ctrl),
            ("Shift", ModKey::Shift),
            ("Alt", ModKey::Alt),
            ("Super", ModKey::Super),
            ("Win", ModKey::Super),
            ("Mod5", ModKey::IsoLevel3Shift),
            ("ISO_Level3_Shift", ModKey::IsoLevel3Shift),
            ("Mod3", ModKey::IsoLevel5Shift),
            ("ISO_Level5_Shift", ModKey::IsoLevel5Shift),
        ] {
            assert_eq!(
                text.parse::<Key>().unwrap(),
                Key {
                    trigger: Trigger::Modifier(modifier),
                    modifiers: modifier.to_modifiers(),
                },
                "parsing `{text}`",
            );
        }
    }

    #[test]
    fn parse_mod_as_trigger() {
        // The mod key keeps its own trigger, which is resolved to a real modifier at runtime.
        assert_eq!(
            "Mod".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::CompositorMod,
                modifiers: Modifiers::COMPOSITOR,
            },
        );

        // It can also be used together with other held modifiers.
        assert_eq!(
            "Ctrl+Mod".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::CompositorMod,
                modifiers: Modifiers::CTRL | Modifiers::COMPOSITOR,
            },
        );

        // `Mod` also works as a held modifier of another trigger.
        assert_eq!(
            "Mod+Control_L".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::Control_L),
                modifiers: Modifiers::COMPOSITOR | Modifiers::CTRL,
            },
        );
    }

    #[test]
    fn parse_multi_modifier_triggers() {
        // A modifier key as the trigger with another held modifier, either spelled as the modifier
        // itself or as its keysym.
        assert_eq!(
            "Ctrl+Alt".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Modifier(ModKey::Alt),
                modifiers: Modifiers::CTRL | Modifiers::ALT,
            },
        );
        assert_eq!(
            "Ctrl+Alt_L".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::Alt_L),
                modifiers: Modifiers::CTRL | Modifiers::ALT,
            },
        );
    }

    #[test]
    fn parse_normalizes_redundant_modifiers() {
        let key = |text: &str| text.parse::<Key>().unwrap();

        // Modifier triggers can be written with or without the redundant modifier.
        assert_eq!(key("Alt+Alt_L"), key("Alt_L"));
        assert_eq!(key("Alt+Alt_R"), key("Alt_R"));
        assert_eq!(key("Alt+Alt"), key("Alt"));
        assert_eq!(key("Alt+Alt+Alt_L"), key("Alt_L"));
        assert_eq!(key("Ctrl+Shift+Control_L"), key("Shift+Control_L"));
        assert_eq!(key("Mod+Mod"), key("Mod"));

        // Duplicate modifiers are fine with non-modifier triggers.
        assert_eq!(key("Alt+Alt+Q"), key("Alt+Q"));
        assert_eq!(key("Mod+Mod+Q"), key("Mod+Q"));

        // Still works if spelled differently.
        assert_eq!(key("Ctrl+Control+Q"), key("Ctrl+Q"));
        assert_eq!(key("Super+Win+Q"), key("Super+Q"));
    }

    #[test]
    fn parse_modifier_trigger_includes_implied_modifier() {
        // The modifier that the trigger implies is part of the key.
        assert_eq!(
            "Alt_L".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::Alt_L),
                modifiers: Modifiers::ALT,
            },
        );
        assert_eq!(
            "Alt+Alt".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Modifier(ModKey::Alt),
                modifiers: Modifiers::ALT,
            },
        );
        // `Mod` is only resolved at runtime, so no trigger implies it.
        assert_eq!(
            "Alt+Mod".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::CompositorMod,
                modifiers: Modifiers::ALT | Modifiers::COMPOSITOR,
            },
        );
    }

    #[test]
    fn key_conflicts() {
        let key = |text: &str| text.parse::<Key>().unwrap();

        // Alt_L and Alt_R conflict with Alt, and vice versa.
        let alt = key("Alt");
        let alt_l = key("Alt_L");
        let alt_r = key("Alt_R");
        assert!(alt.conflicts_with(&alt_l));
        assert!(alt.conflicts_with(&alt_r));
        assert!(alt_l.conflicts_with(&alt));
        assert!(alt_r.conflicts_with(&alt));

        // The left and right keysyms are different keys.
        assert!(!alt_l.conflicts_with(&alt_r));

        // Different modifiers mean different binds, even for the same trigger.
        assert!(!alt.conflicts_with(&key("Ctrl+Alt_L")));

        // Non-overlapping triggers don't conflict, even with the same modifiers.
        assert!(!key("Mod+Q").conflicts_with(&key("Mod+L")));
        assert!(!key("Q").conflicts_with(&key("Ctrl")));

        // Identical keys are duplicates.
        assert!(key("Q").conflicts_with(&key("Q")));
        assert!(alt.conflicts_with(&alt));

        // The compositor mod key is only resolved at runtime, so `Mod` isn't compared against the
        // mod key's own spellings.
        let compositor_mod = key("Mod");
        assert!(!compositor_mod.conflicts_with(&key("Super_L")));
        assert!(!compositor_mod.conflicts_with(&key("Super")));

        // Generic-modifier-only keys are order-independent.
        assert!(key("Ctrl+Alt").conflicts_with(&key("Alt+Ctrl")));
        assert!(key("Mod+Shift+Alt").conflicts_with(&key("Shift+Alt+Mod")));
        assert!(key("Ctrl+Alt").conflicts_with(&key("Alt+Control_L")));
        assert!(key("Ctrl+Alt_L").conflicts_with(&key("Alt+Ctrl")));

        assert!(!key("Ctrl+Alt").conflicts_with(&key("Ctrl+Alt+A")));
    }

    #[test]
    fn null_byte() {
        // Shouldn't panic.
        let _ = "W\0".parse::<Key>();
    }
}
