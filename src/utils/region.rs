use std::cmp::{max, min};
use std::collections::BTreeSet;
use std::sync::Arc;

use sauce_compositor_config::CornerRadius;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size};
use smithay::wayland::compositor::{RectangleKind, RegionAttributes};

/// Analytic rounded-rectangle capsule recovered from a client `wl_region`
/// (e.g. `ext-background-effect-v1` rounded-rect scanlines).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlassCapsule {
    pub rect: Rectangle<i32, Logical>,
    pub corner_radius: CornerRadius,
}

/// Helper for fractionally transforming an i32 region while preserving adjacent rects.
///
/// Naively applying floating point transforms may cause adjacent rects to go misaligned due to
/// rounding differences. This struct helps apply the transforms in such a way as to preserve
/// alignment.
#[derive(Debug, Clone)]
pub struct TransformedRegion {
    /// Non-overlapping rects (usually in surface-local coordinates).
    pub rects: Arc<Vec<Rectangle<i32, Logical>>>,
    /// Analytic rounded capsules recovered from `rects` (used by Liquid Glass SDF shader).
    pub capsules: Option<Arc<Vec<GlassCapsule>>>,
    /// Scale to apply to each rect.
    pub scale: Scale<f64>,
    /// Translation to apply to each rect after scaling.
    pub offset: Point<f64, Logical>,
}

impl TransformedRegion {
    /// Returns an iterator over transformed analytic glass capsules `(geometry, corner_radius)`.
    pub fn iter_capsules(&self) -> impl Iterator<Item = (Rectangle<f64, Logical>, CornerRadius)> + '_ {
        let uniform_scale = ((self.scale.x + self.scale.y) * 0.5) as f32;
        self.capsules.iter().flat_map(move |caps| {
            caps.iter().map(move |cap| {
                let r = cap.rect.to_f64();
                let a = r.loc.upscale(self.scale) + self.offset;
                let b = (r.loc + r.size.to_point()).upscale(self.scale) + self.offset;
                let size = Size::from(((b.x - a.x).max(0.0), (b.y - a.y).max(0.0)));
                let geo = Rectangle::new(a, size);
                let mut radius = CornerRadius {
                    top_left: cap.corner_radius.top_left * uniform_scale,
                    top_right: cap.corner_radius.top_right * uniform_scale,
                    bottom_right: cap.corner_radius.bottom_right * uniform_scale,
                    bottom_left: cap.corner_radius.bottom_left * uniform_scale,
                };
                radius = radius.fit_to(size.w as f32, size.h as f32);
                (geo, radius)
            })
        })
    }

    /// Returns an iterator over the top-left and bottom-right corners of transformed rects.
    pub fn iter(&self) -> impl Iterator<Item = (Point<f64, Logical>, Point<f64, Logical>)> + '_ {
        self.rects.iter().map(|r| {
            // Here we start in a happy i32 world where everything lines up, and rectangle loc +
            // size is exactly equal to the adjacent rectangle's loc.
            //
            // Unfortunately, we're about to descend to the floating point hell. And we *really*
            // want adjacent rects to remain adjacent no matter what. So we'll convert our rects to
            // their extremities (rather than loc and size), and operate on those. Coordinates from
            // adjacent rects will undergo exactly the same floating point operations, so when
            // they're ultimately rounded to physical pixels, they will remain adjacent.
            let r = r.to_f64();

            let mut a = r.loc;
            // f64 is enough to represent this i32 addition exactly.
            let mut b = r.loc + r.size.to_point();

            a = a.upscale(self.scale);
            b = b.upscale(self.scale);

            a += self.offset;
            b += self.offset;

            (a, b)
        })
    }

    /// Intersects damage with this subregion.
    pub fn filter_damage(
        &self,
        // Same coordinate space as self.iter().
        crop: Rectangle<f64, Logical>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        filtered: &mut Vec<Rectangle<i32, Physical>>,
    ) {
        let scale = dst.size.to_f64() / crop.size;

        let cs = crop.size.to_point();

        for (mut a, mut b) in self.iter() {
            // Convert to dst-relative.
            a -= crop.loc;
            b -= crop.loc;

            // Intersect with crop.
            let ia = Point::new(f64::max(a.x, 0.), f64::max(a.y, 0.));
            let ib = Point::new(f64::min(b.x, cs.x), f64::min(b.y, cs.y));
            if ib.x <= ia.x || ib.y <= ia.y {
                // No intersection.
                continue;
            }

            // Round extremities to physical pixels, ensuring that adjacent rectangles stay adjacent
            // at fractional scales.
            let ia = ia.to_physical_precise_round(scale);
            let ib = ib.to_physical_precise_round(scale);

            let r = Rectangle::from_extremities(ia, ib);

            // Intersect with each damage rect.
            for d in damage {
                if let Some(intersection) = r.intersection(*d) {
                    filtered.push(intersection);
                }
            }
        }
    }
}

pub fn region_to_non_overlapping_rects(
    region: &RegionAttributes,
    output: &mut Vec<Rectangle<i32, Logical>>,
) {
    let _span = tracy_client::span!("region_to_non_overlapping_rects");

    output.clear();

    // Collect all unique Y coordinates.
    let ys = BTreeSet::from_iter(
        region
            .rects
            .iter()
            .flat_map(|(_, r)| [r.loc.y, r.loc.y.saturating_add(r.size.h)]),
    );

    let mut ys = ys.into_iter();
    let Some(mut lo) = ys.next() else {
        // The region was empty.
        return;
    };

    // Sorted list of non-overlapping [start, end) tuples.
    let mut spans = Vec::<(i32, i32)>::new();

    // Iterate over Y bands.
    for hi in ys {
        spans.clear();

        'region: for (kind, r) in &region.rects {
            // Skip rects that don't overlap with the Y band.
            if hi <= r.loc.y || r.loc.y.saturating_add(r.size.h) <= lo {
                continue;
            }

            let mut x1 = r.loc.x;
            let mut x2 = r.loc.x.saturating_add(r.size.w);
            if x1 == x2 {
                // Empty rect.
                continue;
            }

            match *kind {
                RectangleKind::Add => {
                    // Iterate over existing spans backwards.
                    for i in (0..spans.len()).rev() {
                        let (start, end) = spans[i];

                        // New span is to the right.
                        if end < x1 {
                            spans.insert(i + 1, (x1, x2));
                            continue 'region;
                        }

                        // New span is to the left.
                        if x2 < start {
                            continue;
                        }

                        // New span overlaps this span; merge them.
                        spans.remove(i);
                        x1 = min(x1, start);
                        x2 = max(x2, end);
                    }

                    spans.insert(0, (x1, x2));
                }
                RectangleKind::Subtract => {
                    // Iterate over existing spans backwards.
                    for i in (0..spans.len()).rev() {
                        let (start, end) = spans[i];

                        // Subtract span is to the right.
                        if end <= x1 {
                            continue 'region;
                        }

                        // Subtract span is to the left.
                        if x2 <= start {
                            continue;
                        }

                        // Subtract span overlaps this span.
                        spans.remove(i);
                        if x2 < end {
                            spans.insert(i, (x2, end));
                        }
                        if start < x1 {
                            spans.insert(i, (start, x1));
                        }
                    }
                }
            }
        }

        for (x1, x2) in spans.drain(..) {
            output.push(Rectangle::from_extremities((x1, lo), (x2, hi)));
        }

        lo = hi;
    }
}

/// Infers a single corner radius (in logical pixels) from the staircase scanlines
/// along one corner of a connected `wl_region` component.
///
/// `insets` contains `(dy, dx)` pairs ordered from the corner edge inward, where
/// `dy >= 0` is the vertical distance from the top/bottom bounding edge and `dx > 0`
/// is the horizontal inset from the left/right bounding edge; `reach_y` is the first
/// `dy` where the component reaches full width (`dx == 0`).
fn infer_corner_radius(reach_y: i32, insets: &[(i32, i32)], max_r: f64) -> f32 {
    if reach_y <= 0 || max_r <= 0.0 {
        return 0.0;
    }

    // Estimate circle radius from curved scanlines using the exact chord inverse:
    // (r - dx)^2 + (r - y)^2 = r^2  =>  r = dx + y + sqrt(2 * dx * y)
    // Subtract 0.45 from `dx` to undo conservative ceil(+0.25) scanline rasterization bias.
    let mut estimates = Vec::with_capacity(insets.len());
    for &(dy, dx) in insets {
        if dx <= 0 {
            continue;
        }
        let y = dy as f64 + 0.5;
        let dx_eff = (dx as f64 - 0.45).max(0.25);
        let r_est = dx_eff + y + (2.0 * dx_eff * y).sqrt();
        if r_est.is_finite() {
            estimates.push(r_est);
        }
    }

    let reach_f = reach_y as f64;
    if estimates.is_empty() {
        return reach_f.min(max_r) as f32;
    }

    estimates.sort_by(|a, b| a.total_cmp(b));
    let median = estimates[estimates.len() / 2];

    // Standard rounded rects (`mid_h > 0`) have exact `reach_y == r`.
    // Full pills (`r == h / 2`, `mid_h == 0`) clip the equator by 1px so `reach_y`
    // under-reports `r`, whereas `median` accurately recovers the full pill radius.
    let chosen = if median > reach_f + 1.5 {
        if median >= max_r * 0.88 {
            max_r
        } else {
            median.round()
        }
    } else {
        reach_f
    };

    chosen.clamp(0.0, max_r) as f32
}

/// Partitions non-overlapping region rectangles into disjoint connected components and
/// recovers each component's analytic bounding box and four corner radii.
///
/// Runs only when a surface commits a new `wl_region` (cached per surface), enabling
/// subpixel-antialiased GPU SDF Liquid Glass rendering on multi-pill surfaces (bar,
/// dock + hover pill, notification stacks, popovers) with zero staircase artifacts.
pub fn extract_glass_capsules(rects: &[Rectangle<i32, Logical>]) -> Vec<GlassCapsule> {
    let n = rects.len();
    if n == 0 {
        return Vec::new();
    }

    // Disjoint-set union over rects touching vertically (with horizontal overlap)
    // or horizontally (with vertical overlap).
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    fn union(parent: &mut [usize], a: usize, b: usize) {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra != rb {
            parent[rb] = ra;
        }
    }

    for i in 0..n {
        let a = rects[i];
        let ax1 = a.loc.x;
        let ay1 = a.loc.y;
        let ax2 = ax1.saturating_add(a.size.w);
        let ay2 = ay1.saturating_add(a.size.h);

        for (j, b) in rects.iter().enumerate().skip(i + 1) {
            let bx1 = b.loc.x;
            let by1 = b.loc.y;
            let bx2 = bx1.saturating_add(b.size.w);
            let by2 = by1.saturating_add(b.size.h);

            // `region_to_non_overlapping_rects` outputs rects sorted by ascending y1.
            if by1 > ay2 {
                break;
            }

            let vert_touch = (ay2 == by1 || by2 == ay1) && ax1 < bx2 && bx1 < ax2;
            let horiz_touch = (ax2 == bx1 || bx2 == ax1) && ay1 < by2 && by1 < ay2;
            if vert_touch || horiz_touch {
                union(&mut parent, i, j);
            }
        }
    }

    // Group indices by component root in stable order.
    let mut root_to_comp = vec![usize::MAX; n];
    let mut comps: Vec<Vec<usize>> = Vec::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        let idx = if root_to_comp[r] == usize::MAX {
            let new_idx = comps.len();
            root_to_comp[r] = new_idx;
            comps.push(Vec::new());
            new_idx
        } else {
            root_to_comp[r]
        };
        comps[idx].push(i);
    }

    let mut capsules = Vec::with_capacity(comps.len());
    let mut tl_insets = Vec::new();
    let mut tr_insets = Vec::new();
    let mut br_insets = Vec::new();
    let mut bl_insets = Vec::new();

    for comp in comps {
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;

        for &idx in &comp {
            let r = rects[idx];
            min_x = min(min_x, r.loc.x);
            min_y = min(min_y, r.loc.y);
            max_x = max(max_x, r.loc.x.saturating_add(r.size.w));
            max_y = max(max_y, r.loc.y.saturating_add(r.size.h));
        }

        let w = max_x.saturating_sub(min_x);
        let h = max_y.saturating_sub(min_y);
        if w <= 0 || h <= 0 {
            continue;
        }

        let bbox = Rectangle::from_extremities((min_x, min_y), (max_x, max_y));
        let half_h = h / 2;
        let max_r = (min(w, h) as f64) * 0.5;

        let mut tl_reach = half_h;
        let mut tr_reach = half_h;
        let mut br_reach = half_h;
        let mut bl_reach = half_h;

        tl_insets.clear();
        tr_insets.clear();
        br_insets.clear();
        bl_insets.clear();

        for &idx in &comp {
            let r = rects[idx];
            let rx1 = r.loc.x;
            let ry1 = r.loc.y;
            let rx2 = rx1.saturating_add(r.size.w);
            let ry2 = ry1.saturating_add(r.size.h);

            let top_dy = ry1 - min_y;
            let bot_dy = max_y - ry2;

            if rx1 == min_x {
                if top_dy < tl_reach {
                    tl_reach = top_dy;
                }
                if bot_dy < bl_reach {
                    bl_reach = bot_dy;
                }
            }
            if rx2 == max_x {
                if top_dy < tr_reach {
                    tr_reach = top_dy;
                }
                if bot_dy < br_reach {
                    br_reach = bot_dy;
                }
            }
        }

        // Gather scanline insets in each corner zone (limit samples to the outer curved band).
        for &idx in &comp {
            let r = rects[idx];
            let rx1 = r.loc.x;
            let ry1 = r.loc.y;
            let rx2 = rx1.saturating_add(r.size.w);
            let ry2 = ry1.saturating_add(r.size.h);

            let top_dy = ry1 - min_y;
            let bot_dy = max_y - ry2;

            if top_dy < tl_reach && rx1 > min_x {
                tl_insets.push((top_dy, rx1 - min_x));
            }
            if top_dy < tr_reach && rx2 < max_x {
                tr_insets.push((top_dy, max_x - rx2));
            }
            if bot_dy < br_reach && rx2 < max_x {
                br_insets.push((bot_dy, max_x - rx2));
            }
            if bot_dy < bl_reach && rx1 > min_x {
                bl_insets.push((bot_dy, rx1 - min_x));
            }
        }

        let tl = infer_corner_radius(tl_reach, &tl_insets, max_r);
        let tr = infer_corner_radius(tr_reach, &tr_insets, max_r);
        let br = infer_corner_radius(br_reach, &br_insets, max_r);
        let bl = infer_corner_radius(bl_reach, &bl_insets, max_r);

        let corner_radius = CornerRadius {
            top_left: tl,
            top_right: tr,
            bottom_right: br,
            bottom_left: bl,
        }
        .fit_to(w as f32, h as f32);

        capsules.push(GlassCapsule {
            rect: bbox,
            corner_radius,
        });
    }

    capsules
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use insta::assert_snapshot;
    use proptest::prelude::*;
    use smithay::utils::{Logical, Point, Rectangle, Size};
    use smithay::wayland::compositor::{RectangleKind, RegionAttributes};

    use super::region_to_non_overlapping_rects;

    #[allow(clippy::type_complexity)]
    fn check(rects: &[(RectangleKind, (i32, i32, i32, i32))]) -> String {
        let region = RegionAttributes {
            rects: rects
                .iter()
                .map(|(kind, (x1, y1, x2, y2))| {
                    (*kind, Rectangle::from_extremities((*x1, *y1), (*x2, *y2)))
                })
                .collect(),
        };
        let mut output = Vec::new();
        region_to_non_overlapping_rects(&region, &mut output);
        let mut s = String::new();
        for r in &output {
            let x1 = r.loc.x;
            let y1 = r.loc.y;
            let x2 = x1 + r.size.w;
            let y2 = y1 + r.size.h;
            writeln!(s, "{x1:2} {y1:2} - {x2:2} {y2:2}").unwrap();
        }
        s
    }

    #[test]
    fn test_region_to_non_overlapping_rects() {
        use RectangleKind::*;

        // empty_region
        assert_snapshot!(check(&[]), @"");

        // single_rectangle
        assert_snapshot!(check(&[(Add, (0, 0, 10, 10))]), @" 0  0 - 10 10");

        // empty_rectangle
        assert_snapshot!(check(&[(Add, (0, 0, 0, 1))]), @"");
        assert_snapshot!(check(&[(Add, (0, 0, 1, 0))]), @"");

        // two_non_overlapping
        assert_snapshot!(
            check(&[(Add, (0, 0, 5, 10)), (Add, (7, 0, 12, 10))]),
            @"
        0  0 -  5 10
        7  0 - 12 10
        "
        );

        // two_overlapping
        assert_snapshot!(
            check(&[(Add, (0, 0, 10, 10)), (Add, (5, 5, 15, 15))]),
            @"
        0  0 - 10  5
        0  5 - 15 10
        5 10 - 15 15
        "
        );

        // subtraction
        assert_snapshot!(
            check(&[(Add, (0, 0, 20, 20)), (Subtract, (5, 5, 15, 15))]),
            @"
         0  0 - 20  5
         0  5 -  5 15
        15  5 - 20 15
         0 15 - 20 20
        "
        );

        // adjacent_rectangles
        assert_snapshot!(
            check(&[(Add, (0, 0, 10, 10)), (Add, (10, 0, 20, 10))]),
            @" 0  0 - 20 10"
        );
    }

    // A client can send a region like wl_region.add(0, i32::MAX, 1, 1), and smithay stores the
    // coordinates as they came in. Computing the rect extremities must not overflow here, since
    // that panics with overflow-checks on.
    #[test]
    fn test_extremity_overflow() {
        let region = RegionAttributes {
            rects: vec![
                (
                    RectangleKind::Add,
                    Rectangle::new(Point::new(0, i32::MAX), Size::new(1, 1)),
                ),
                (
                    RectangleKind::Add,
                    Rectangle::new(Point::new(i32::MAX, 0), Size::new(1, 1)),
                ),
            ],
        };

        // Both rects are degenerate after clamping, so nothing comes out.
        let mut output = Vec::new();
        region_to_non_overlapping_rects(&region, &mut output);
        assert!(output.is_empty());
    }

    fn rasterize_rounded_rect_region(x: i32, y: i32, w: i32, h: i32, r: i32) -> RegionAttributes {
        let mut rects = Vec::new();
        if r <= 0 {
            rects.push((
                RectangleKind::Add,
                Rectangle::new(Point::new(x, y), Size::new(w, h)),
            ));
            return RegionAttributes { rects };
        }
        let r = r.min(w.min(h) / 2);
        for dy in 0..r {
            let cy = r as f64 - (dy as f64 + 0.5);
            let inside = (r as f64) * (r as f64) - cy * cy;
            let chord = if inside > 0.0 { inside.sqrt() } else { 0.0 };
            let dx = (r as f64 - chord + 0.25).ceil().max(0.0) as i32;
            let row_w = w - 2 * dx;
            if row_w > 0 {
                rects.push((
                    RectangleKind::Add,
                    Rectangle::new(Point::new(x + dx, y + dy), Size::new(row_w, 1)),
                ));
                rects.push((
                    RectangleKind::Add,
                    Rectangle::new(Point::new(x + dx, y + h - 1 - dy), Size::new(row_w, 1)),
                ));
            }
        }
        let mid_h = h - 2 * r;
        if mid_h > 0 {
            rects.push((
                RectangleKind::Add,
                Rectangle::new(Point::new(x, y + r), Size::new(w, mid_h)),
            ));
        }
        RegionAttributes { rects }
    }

    #[test]
    fn test_extract_glass_capsules_standard_and_pill() {
        use super::extract_glass_capsules;

        // Sharp rect (defloated bar)
        let mut out = Vec::new();
        region_to_non_overlapping_rects(&rasterize_rounded_rect_region(0, 0, 1600, 36, 0), &mut out);
        let caps = extract_glass_capsules(&out);
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].rect, Rectangle::new(Point::new(0, 0), Size::new(1600, 36)));
        assert_eq!(caps[0].corner_radius.top_left, 0.0);

        // Standard bar (r = 13), popover (r = 16), dock (r = 20)
        for &(w, h, r) in &[(1600, 36, 13), (360, 480, 16), (420, 60, 20), (340, 88, 14)] {
            let mut rects = Vec::new();
            region_to_non_overlapping_rects(&rasterize_rounded_rect_region(12, 8, w, h, r), &mut rects);
            let caps = extract_glass_capsules(&rects);
            assert_eq!(caps.len(), 1, "expected 1 capsule for ({w}x{h}, r={r})");
            assert_eq!(caps[0].rect, Rectangle::new(Point::new(12, 8), Size::new(w, h)));
            assert!((caps[0].corner_radius.top_left - r as f32).abs() <= 1.0);
            assert!((caps[0].corner_radius.top_right - r as f32).abs() <= 1.0);
            assert!((caps[0].corner_radius.bottom_right - r as f32).abs() <= 1.0);
            assert!((caps[0].corner_radius.bottom_left - r as f32).abs() <= 1.0);
        }

        // Full pill (h = 36, r = 18)
        let mut pill_rects = Vec::new();
        region_to_non_overlapping_rects(&rasterize_rounded_rect_region(10, 10, 140, 36, 18), &mut pill_rects);
        let caps = extract_glass_capsules(&pill_rects);
        assert_eq!(caps.len(), 1);
        assert!((caps[0].corner_radius.top_left - 18.0).abs() <= 1.0);
        assert!((caps[0].corner_radius.bottom_right - 18.0).abs() <= 1.0);

        // Multi-capsule: dock + floating hover pill above it
        let mut combined = rasterize_rounded_rect_region(100, 40, 420, 60, 20);
        let pill = rasterize_rounded_rect_region(240, 4, 120, 24, 12);
        combined.rects.extend(pill.rects);
        let mut multi_rects = Vec::new();
        region_to_non_overlapping_rects(&combined, &mut multi_rects);
        let caps = extract_glass_capsules(&multi_rects);
        assert_eq!(caps.len(), 2);
        assert!((caps[0].corner_radius.top_left - 12.0).abs() <= 1.0);
        assert!((caps[1].corner_radius.top_left - 20.0).abs() <= 1.0);
    }

    proptest! {
        #[test]
        fn non_overlapping_output(
            rects in proptest::collection::vec(
                (
                    prop_oneof![Just(RectangleKind::Add), Just(RectangleKind::Subtract)],
                    (0..20i32, 0..20i32, 0..20i32, 0..20i32),
                ),
                1..10,
            )
        ) {
            let region = RegionAttributes {
                rects: rects
                    .into_iter()
                    .map(|(kind, (x, y, w, h))| {
                        (kind, Rectangle::new(Point::new(x, y), Size::new(w, h)))
                    })
                    .collect(),
            };

            let mut output: Vec<Rectangle<i32, Logical>> = Vec::new();
            region_to_non_overlapping_rects(&region, &mut output);

            for i in 0..output.len() {
                prop_assert!(!output[i].is_empty());

                // Verify no pair of output rectangles overlaps.
                for j in (i + 1)..output.len() {
                    prop_assert!(
                        !output[i].overlaps(output[j]),
                        "rectangles overlap: {:?} and {:?}",
                        output[i],
                        output[j],
                    );
                }
            }
        }
    }
}
