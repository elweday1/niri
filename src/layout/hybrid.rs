//! Hybrid per-workspace layout engines (`niri` + `biri` + `tiri`), window physics
//! (magnetic float snapping, minimize-to-rect genie morph), native scratchpads, and Gaming Mode.

use std::collections::BTreeMap;

use sauce_compositor_ipc::{
    GamingModeConfig, Rect, ScratchpadConfig, ScratchpadEdge, ScratchpadInfo,
};

/// Split orientation for `WorkspaceLayoutMode::SplitTree` (`tiri`-style BSP tiling).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAxis {
    Horizontal,
    Vertical,
}

impl SplitAxis {
    pub fn flip(self) -> Self {
        match self {
            Self::Horizontal => Self::Vertical,
            Self::Vertical => Self::Horizontal,
        }
    }
}

/// Binary split-tree node for `WorkspaceLayoutMode::SplitTree`.
#[derive(Debug, Clone, PartialEq)]
pub enum SplitTreeNode {
    Leaf(u64),
    Split {
        axis: SplitAxis,
        /// Split ratio in `[0.1, 0.9]`.
        ratio: f64,
        first: Box<SplitTreeNode>,
        second: Box<SplitTreeNode>,
    },
}

/// Per-workspace BSP split-tree state (`tiri`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SplitTree {
    pub root: Option<SplitTreeNode>,
}

impl SplitTree {
    pub fn new() -> Self {
        Self { root: None }
    }

    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// Insert `window_id` into the tree, alternating split axis for balanced BSP geometry.
    pub fn insert(&mut self, window_id: u64, initial_axis: SplitAxis) {
        if self.contains(window_id) {
            return;
        }
        match self.root.take() {
            None => self.root = Some(SplitTreeNode::Leaf(window_id)),
            Some(node) => self.root = Some(insert_node(node, window_id, initial_axis)),
        }
    }

    /// Remove `window_id` from the tree, collapsing its parent split cleanly.
    pub fn remove(&mut self, window_id: u64) -> bool {
        let Some(root) = self.root.take() else {
            return false;
        };
        let (new_root, removed) = remove_node(root, window_id);
        self.root = new_root;
        removed
    }

    /// Adjust the split ratio of the parent split containing `window_id` by `delta`.
    pub fn adjust_ratio(&mut self, window_id: u64, delta: f64) -> bool {
        let Some(root) = self.root.as_mut() else {
            return false;
        };
        adjust_ratio_node(root, window_id, delta)
    }

    pub fn contains(&self, window_id: u64) -> bool {
        self.root
            .as_ref()
            .is_some_and(|n| node_contains(n, window_id))
    }

    /// Compute exact logical tile rects for every window in the split tree within `bounds`.
    pub fn compute_rects(&self, bounds: Rect, gaps: f64) -> Vec<(u64, Rect)> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            let inner = Rect {
                x: bounds.x + gaps,
                y: bounds.y + gaps,
                width: (bounds.width - gaps * 2.0).max(1.0),
                height: (bounds.height - gaps * 2.0).max(1.0),
            };
            compute_node_rects(root, inner, gaps, &mut out);
        }
        out
    }
}

fn node_contains(node: &SplitTreeNode, id: u64) -> bool {
    match node {
        SplitTreeNode::Leaf(w) => *w == id,
        SplitTreeNode::Split { first, second, .. } => {
            node_contains(first, id) || node_contains(second, id)
        }
    }
}

fn insert_node(node: SplitTreeNode, window_id: u64, axis: SplitAxis) -> SplitTreeNode {
    match node {
        SplitTreeNode::Leaf(existing) => SplitTreeNode::Split {
            axis,
            ratio: 0.5,
            first: Box::new(SplitTreeNode::Leaf(existing)),
            second: Box::new(SplitTreeNode::Leaf(window_id)),
        },
        SplitTreeNode::Split {
            axis: cur_axis,
            ratio,
            first,
            second,
        } => {
            let next_axis = cur_axis.flip();
            let first_count = leaf_count(&first);
            let second_count = leaf_count(&second);
            if second_count <= first_count {
                SplitTreeNode::Split {
                    axis: cur_axis,
                    ratio,
                    first,
                    second: Box::new(insert_node(*second, window_id, next_axis)),
                }
            } else {
                SplitTreeNode::Split {
                    axis: cur_axis,
                    ratio,
                    first: Box::new(insert_node(*first, window_id, next_axis)),
                    second,
                }
            }
        }
    }
}

fn leaf_count(node: &SplitTreeNode) -> usize {
    match node {
        SplitTreeNode::Leaf(_) => 1,
        SplitTreeNode::Split { first, second, .. } => leaf_count(first) + leaf_count(second),
    }
}

fn remove_node(node: SplitTreeNode, window_id: u64) -> (Option<SplitTreeNode>, bool) {
    match node {
        SplitTreeNode::Leaf(w) => {
            if w == window_id {
                (None, true)
            } else {
                (Some(SplitTreeNode::Leaf(w)), false)
            }
        }
        SplitTreeNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let (new_first, rem_first) = remove_node(*first, window_id);
            if rem_first {
                return match new_first {
                    None => (Some(*second), true),
                    Some(f) => (
                        Some(SplitTreeNode::Split {
                            axis,
                            ratio,
                            first: Box::new(f),
                            second,
                        }),
                        true,
                    ),
                };
            }
            let (new_second, rem_second) = remove_node(*second, window_id);
            if rem_second {
                return match new_second {
                    None => (new_first, true),
                    Some(s) => (
                        Some(SplitTreeNode::Split {
                            axis,
                            ratio,
                            first: Box::new(new_first.unwrap()),
                            second: Box::new(s),
                        }),
                        true,
                    ),
                };
            }
            (
                Some(SplitTreeNode::Split {
                    axis,
                    ratio,
                    first: Box::new(new_first.unwrap()),
                    second: Box::new(new_second.unwrap()),
                }),
                false,
            )
        }
    }
}

fn adjust_ratio_node(node: &mut SplitTreeNode, window_id: u64, delta: f64) -> bool {
    match node {
        SplitTreeNode::Leaf(_) => false,
        SplitTreeNode::Split {
            ratio,
            first,
            second,
            ..
        } => {
            if matches!(first.as_ref(), SplitTreeNode::Leaf(w) if *w == window_id)
                || matches!(second.as_ref(), SplitTreeNode::Leaf(w) if *w == window_id)
            {
                *ratio = (*ratio + delta).clamp(0.1, 0.9);
                return true;
            }
            adjust_ratio_node(first, window_id, delta)
                || adjust_ratio_node(second, window_id, delta)
        }
    }
}

fn compute_node_rects(node: &SplitTreeNode, bounds: Rect, gaps: f64, out: &mut Vec<(u64, Rect)>) {
    match node {
        SplitTreeNode::Leaf(id) => out.push((*id, bounds)),
        SplitTreeNode::Split {
            axis,
            ratio,
            first,
            second,
        } => match axis {
            SplitAxis::Horizontal => {
                let avail_w = (bounds.width - gaps).max(2.0);
                let w1 = (avail_w * ratio).round();
                let w2 = (avail_w - w1).max(1.0);
                let r1 = Rect {
                    x: bounds.x,
                    y: bounds.y,
                    width: w1.max(1.0),
                    height: bounds.height,
                };
                let r2 = Rect {
                    x: bounds.x + w1 + gaps,
                    y: bounds.y,
                    width: w2,
                    height: bounds.height,
                };
                compute_node_rects(first, r1, gaps, out);
                compute_node_rects(second, r2, gaps, out);
            }
            SplitAxis::Vertical => {
                let avail_h = (bounds.height - gaps).max(2.0);
                let h1 = (avail_h * ratio).round();
                let h2 = (avail_h - h1).max(1.0);
                let r1 = Rect {
                    x: bounds.x,
                    y: bounds.y,
                    width: bounds.width,
                    height: h1.max(1.0),
                };
                let r2 = Rect {
                    x: bounds.x,
                    y: bounds.y + h1 + gaps,
                    width: bounds.width,
                    height: h2,
                };
                compute_node_rects(first, r1, gaps, out);
                compute_node_rects(second, r2, gaps, out);
            }
        },
    }
}

/// Compute `biri`-style vertical scrollable column strip geometry for portrait monitors.
///
/// Each entry is `(window_id, height_proportion)` where `height_proportion` is in `(0, 1]`.
pub fn compute_vertical_scroll_rects(
    windows: &[(u64, f64)],
    viewport: Rect,
    gaps: f64,
    scroll_offset: f64,
) -> Vec<(u64, Rect)> {
    let mut out = Vec::with_capacity(windows.len());
    let tile_w = (viewport.width - gaps * 2.0).max(1.0);
    let mut cursor_y = viewport.y + gaps - scroll_offset;

    for &(id, prop) in windows {
        let clamped = prop.clamp(0.1, 1.0);
        let tile_h = ((viewport.height - gaps * 2.0) * clamped).max(1.0);
        out.push((
            id,
            Rect {
                x: viewport.x + gaps,
                y: cursor_y,
                width: tile_w,
                height: tile_h,
            },
        ));
        cursor_y += tile_h + gaps;
    }

    out
}

/// Magnetic edge, corner, and center-axis snapping for interactive floating window drags.
///
/// Returns the snapped `(x, y)` origin for `rect` within `workspace_bounds`.
pub fn compute_magnetic_snap(rect: Rect, workspace_bounds: Rect, snap_px: f64) -> (f64, f64) {
    if snap_px <= 0.0 || !snap_px.is_finite() {
        return (rect.x, rect.y);
    }

    let mut x = rect.x;
    let mut y = rect.y;

    let left_edge = workspace_bounds.x;
    let right_edge = workspace_bounds.x + workspace_bounds.width - rect.width;
    let center_x = workspace_bounds.x + (workspace_bounds.width - rect.width) * 0.5;

    let top_edge = workspace_bounds.y;
    let bottom_edge = workspace_bounds.y + workspace_bounds.height - rect.height;
    let center_y = workspace_bounds.y + (workspace_bounds.height - rect.height) * 0.5;

    if (x - left_edge).abs() <= snap_px {
        x = left_edge;
    } else if (x - right_edge).abs() <= snap_px {
        x = right_edge;
    } else if (x - center_x).abs() <= snap_px {
        x = center_x;
    }

    if (y - top_edge).abs() <= snap_px {
        y = top_edge;
    } else if (y - bottom_edge).abs() <= snap_px {
        y = bottom_edge;
    } else if (y - center_y).abs() <= snap_px {
        y = center_y;
    }

    (x, y)
}

/// Compute genie / scale-to-dock morph rect at normalized progress `t` in `[0.0, 1.0]`.
///
/// At `t = 0.0` returns `from`; at `t = 1.0` returns `target` (or bottom-center dock fallback).
pub fn compute_minimize_morph(
    from: Rect,
    target: Option<Rect>,
    viewport: Rect,
    progress: f64,
) -> Rect {
    let t = progress.clamp(0.0, 1.0);
    // Cubic ease-out for crisp spring-like dock convergence.
    let ease = 1.0 - (1.0 - t).powi(3);
    let dst = target.unwrap_or(Rect {
        x: viewport.x + viewport.width * 0.5 - 24.0,
        y: viewport.y + viewport.height - 8.0,
        width: 48.0,
        height: 8.0,
    });

    Rect {
        x: from.x + (dst.x - from.x) * ease,
        y: from.y + (dst.y - from.y) * ease,
        width: (from.width + (dst.width - from.width) * ease).max(1.0),
        height: (from.height + (dst.height - from.height) * ease).max(1.0),
    }
}

/// Compute spring slide-in/out geometry for a named scratchpad at normalized progress `t` in `[0, 1]`.
pub fn compute_scratchpad_rect(
    viewport: Rect,
    edge: ScratchpadEdge,
    width_proportion: f64,
    height_proportion: f64,
    progress: f64,
) -> Rect {
    let t = progress.clamp(0.0, 1.0);
    let w = (viewport.width * width_proportion.clamp(0.1, 1.0)).round();
    let h = (viewport.height * height_proportion.clamp(0.1, 1.0)).round();
    let cx = viewport.x + (viewport.width - w) * 0.5;
    let cy = viewport.y + (viewport.height - h) * 0.5;

    match edge {
        ScratchpadEdge::Top => {
            let hidden_y = viewport.y - h;
            let shown_y = viewport.y + 12.0;
            Rect {
                x: cx,
                y: hidden_y + (shown_y - hidden_y) * t,
                width: w,
                height: h,
            }
        }
        ScratchpadEdge::Bottom => {
            let hidden_y = viewport.y + viewport.height;
            let shown_y = viewport.y + viewport.height - h - 12.0;
            Rect {
                x: cx,
                y: hidden_y + (shown_y - hidden_y) * t,
                width: w,
                height: h,
            }
        }
        ScratchpadEdge::Left => {
            let hidden_x = viewport.x - w;
            let shown_x = viewport.x + 12.0;
            Rect {
                x: hidden_x + (shown_x - hidden_x) * t,
                y: cy,
                width: w,
                height: h,
            }
        }
        ScratchpadEdge::Right => {
            let hidden_x = viewport.x + viewport.width;
            let shown_x = viewport.x + viewport.width - w - 12.0;
            Rect {
                x: hidden_x + (shown_x - hidden_x) * t,
                y: cy,
                width: w,
                height: h,
            }
        }
        ScratchpadEdge::Center => {
            let scale = 0.85 + 0.15 * t;
            let sw = (w * scale).max(1.0);
            let sh = (h * scale).max(1.0);
            Rect {
                x: viewport.x + (viewport.width - sw) * 0.5,
                y: viewport.y + (viewport.height - sh) * 0.5,
                width: sw,
                height: sh,
            }
        }
    }
}

/// Runtime slot state for a named native scratchpad.
#[derive(Debug, Clone)]
pub struct ScratchpadSlot {
    pub config: ScratchpadConfig,
    pub window_id: Option<u64>,
    pub visible: bool,
}

/// Manages configured and dynamically created named scratchpad slots.
#[derive(Debug, Default, Clone)]
pub struct ScratchpadManager {
    pub slots: BTreeMap<String, ScratchpadSlot>,
}

impl ScratchpadManager {
    pub fn sync_configs(&mut self, configs: &[ScratchpadConfig]) {
        for cfg in configs {
            self.slots
                .entry(cfg.name.clone())
                .and_modify(|slot| slot.config = cfg.clone())
                .or_insert_with(|| ScratchpadSlot {
                    config: cfg.clone(),
                    window_id: None,
                    visible: false,
                });
        }
    }

    pub fn ensure_slot(&mut self, name: &str) -> &mut ScratchpadSlot {
        self.slots
            .entry(name.to_owned())
            .or_insert_with(|| ScratchpadSlot {
                config: ScratchpadConfig {
                    name: name.to_owned(),
                    ..ScratchpadConfig::default()
                },
                window_id: None,
                visible: false,
            })
    }

    pub fn bind_window(&mut self, name: &str, window_id: u64) -> ScratchpadInfo {
        // Detach window from any previous scratchpad slot.
        for slot in self.slots.values_mut() {
            if slot.window_id == Some(window_id) {
                slot.window_id = None;
                slot.visible = false;
            }
        }
        let slot = self.ensure_slot(name);
        slot.window_id = Some(window_id);
        slot.visible = false;
        ScratchpadInfo {
            name: slot.config.name.clone(),
            window_id: slot.window_id,
            visible: slot.visible,
            edge: slot.config.edge,
        }
    }

    pub fn toggle(&mut self, name: &str) -> ScratchpadInfo {
        let slot = self.ensure_slot(name);
        slot.visible = !slot.visible;
        ScratchpadInfo {
            name: slot.config.name.clone(),
            window_id: slot.window_id,
            visible: slot.visible,
            edge: slot.config.edge,
        }
    }

    pub fn on_window_closed(&mut self, window_id: u64) {
        for slot in self.slots.values_mut() {
            if slot.window_id == Some(window_id) {
                slot.window_id = None;
                slot.visible = false;
            }
        }
    }

    pub fn list(&self) -> Vec<ScratchpadInfo> {
        self.slots
            .values()
            .map(|s| ScratchpadInfo {
                name: s.config.name.clone(),
                window_id: s.window_id,
                visible: s.visible,
                edge: s.config.edge,
            })
            .collect()
    }
}

/// Stashed metadata for a minimized window.
#[derive(Debug, Clone)]
pub struct MinimizedWindowEntry {
    pub window_id: u64,
    pub target_rect: Option<Rect>,
    pub was_floating: bool,
    pub source_workspace_id: Option<u64>,
}

/// Tracks automatic (fullscreen-triggered) and manual Gaming Mode state.
#[derive(Debug, Default, Clone)]
pub struct GamingModeTracker {
    pub manual_override: Option<bool>,
    pub active: bool,
    pub window_id: Option<u64>,
}

impl GamingModeTracker {
    /// Recompute Gaming Mode status given config and currently focused fullscreen window id.
    ///
    /// Returns `Some((active, window_id))` if and only if the effective state changed.
    pub fn recompute(
        &mut self,
        config: &GamingModeConfig,
        active_fullscreen_window: Option<u64>,
    ) -> Option<(bool, Option<u64>)> {
        let (next_active, next_window) = match self.manual_override {
            Some(true) => (true, active_fullscreen_window),
            Some(false) => (false, None),
            None => {
                if config.auto_detect_fullscreen && active_fullscreen_window.is_some() {
                    (true, active_fullscreen_window)
                } else {
                    (false, None)
                }
            }
        };

        if next_active != self.active || next_window != self.window_id {
            self.active = next_active;
            self.window_id = next_window;
            Some((next_active, next_window))
        } else {
            None
        }
    }

    pub fn should_bypass_blur(&self, config: &GamingModeConfig) -> bool {
        self.active && config.bypass_blur
    }

    pub fn should_suppress_gestures(&self, config: &GamingModeConfig) -> bool {
        self.active && config.suppress_gestures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_tree_bsp_inserts_adjusts_ratio_and_removes_cleanly() {
        let mut tree = SplitTree::new();
        let bounds = Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };

        tree.insert(1, SplitAxis::Horizontal);
        let rects1 = tree.compute_rects(bounds, 10.0);
        assert_eq!(rects1.len(), 1);
        assert_eq!(rects1[0].1.width, 1900.0);
        assert_eq!(rects1[0].1.height, 1060.0);

        tree.insert(2, SplitAxis::Horizontal);
        tree.insert(3, SplitAxis::Horizontal);
        let rects3 = tree.compute_rects(bounds, 10.0);
        assert_eq!(rects3.len(), 3);
        // Window 1 on left half, 2 & 3 split vertically on right half.
        let r1 = rects3.iter().find(|(id, _)| *id == 1).unwrap().1;
        let r2 = rects3.iter().find(|(id, _)| *id == 2).unwrap().1;
        let r3 = rects3.iter().find(|(id, _)| *id == 3).unwrap().1;
        assert!(r2.x > r1.x);
        assert!(r3.y > r2.y);

        assert!(tree.adjust_ratio(2, 0.15));
        let rects3_adj = tree.compute_rects(bounds, 10.0);
        let r2_adj = rects3_adj.iter().find(|(id, _)| *id == 2).unwrap().1;
        assert!(r2_adj.height > r2.height);

        assert!(tree.remove(2));
        let rects2 = tree.compute_rects(bounds, 10.0);
        assert_eq!(rects2.len(), 2);
        assert!(tree.remove(1));
        assert!(tree.remove(3));
        assert!(tree.is_empty());
    }

    #[test]
    fn vertical_scroll_layout_stacks_windows_with_gaps_and_offset() {
        let viewport = Rect {
            x: 0.0,
            y: 0.0,
            width: 1080.0,
            height: 1920.0,
        };
        let rects = compute_vertical_scroll_rects(&[(10, 0.5), (20, 0.5)], viewport, 16.0, 100.0);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].1.x, 16.0);
        assert_eq!(rects[0].1.width, 1048.0);
        assert_eq!(rects[0].1.y, 16.0 - 100.0);
        assert!(rects[1].1.y > rects[0].1.y + rects[0].1.height);
    }

    #[test]
    fn magnetic_snap_snaps_edges_corners_and_center() {
        let ws = Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        // Near top-left corner within 12px
        let (x, y) = compute_magnetic_snap(
            Rect {
                x: 8.0,
                y: 9.0,
                width: 400.0,
                height: 300.0,
            },
            ws,
            12.0,
        );
        assert_eq!((x, y), (0.0, 0.0));

        // Near bottom-right corner within 12px
        let (x2, y2) = compute_magnetic_snap(
            Rect {
                x: 1515.0,
                y: 774.0,
                width: 400.0,
                height: 300.0,
            },
            ws,
            12.0,
        );
        assert_eq!((x2, y2), (1520.0, 780.0));
    }

    #[test]
    fn minimize_morph_and_scratchpad_slide_interpolate_cleanly() {
        let vp = Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        let from = Rect {
            x: 200.0,
            y: 100.0,
            width: 800.0,
            height: 600.0,
        };
        let target = Rect {
            x: 900.0,
            y: 1040.0,
            width: 48.0,
            height: 36.0,
        };
        assert_eq!(compute_minimize_morph(from, Some(target), vp, 0.0), from);
        assert_eq!(compute_minimize_morph(from, Some(target), vp, 1.0), target);

        let sp_hidden = compute_scratchpad_rect(vp, ScratchpadEdge::Top, 0.5, 0.5, 0.0);
        let sp_shown = compute_scratchpad_rect(vp, ScratchpadEdge::Top, 0.5, 0.5, 1.0);
        assert!(sp_hidden.y < 0.0);
        assert_eq!(sp_shown.y, 12.0);
    }

    #[test]
    fn gaming_mode_tracker_handles_auto_and_manual_overrides() {
        let cfg = GamingModeConfig::default();
        let mut tracker = GamingModeTracker::default();
        assert_eq!(tracker.recompute(&cfg, None), None);
        assert_eq!(tracker.recompute(&cfg, Some(7)), Some((true, Some(7))));
        assert!(tracker.should_bypass_blur(&cfg));
        assert!(tracker.should_suppress_gestures(&cfg));
        assert_eq!(tracker.recompute(&cfg, None), Some((false, None)));

        tracker.manual_override = Some(true);
        assert_eq!(tracker.recompute(&cfg, None), Some((true, None)));
        tracker.manual_override = Some(false);
        assert_eq!(tracker.recompute(&cfg, Some(7)), Some((false, None)));
    }
}
