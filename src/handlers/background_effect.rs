use std::sync::{Arc, Mutex};

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::background_effect::{
    self, BackgroundEffectSurfaceCachedState, ExtBackgroundEffectHandler,
};
use smithay::wayland::compositor::{
    add_post_commit_hook, with_states, RegionAttributes, SurfaceData,
};

use crate::compositor::State;
use crate::utils::region::{extract_glass_capsules, region_to_non_overlapping_rects, GlassCapsule};

/// Per-surface cache for processed blur region (non-overlapping rects & extracted capsules).
#[derive(Default)]
struct CachedBlurRegionUserData(Mutex<CachedBlurRegionInner>);

#[derive(Default)]
struct CachedBlurRegionInner {
    /// Whether a region change is pending to be committed.
    pending_dirty: bool,
    /// Whether the region must be recomputed.
    dirty: bool,
    /// Whether the post-commit hook has been registered for this surface.
    hook_registered: bool,
    /// Cached non-overlapping rects in surface-local coordinates.
    ///
    /// `None` means there's no blur region.
    rects: Option<Arc<Vec<Rectangle<i32, Logical>>>>,
    /// Cached analytic rounded capsules extracted from `rects` for Liquid Glass rendering.
    capsules: Option<Arc<Vec<GlassCapsule>>>,
}

/// Gets the cached blur region and extracted rounded capsules for a surface,
/// lazily recomputing if dirty.
#[allow(clippy::type_complexity)]
pub fn get_cached_blur_region_with_capsules(
    states: &SurfaceData,
) -> (
    Option<Arc<Vec<Rectangle<i32, Logical>>>>,
    Option<Arc<Vec<GlassCapsule>>>,
) {
    let cache = states
        .data_map
        .get_or_insert_threadsafe(CachedBlurRegionUserData::default);
    let mut guard = cache.0.lock().unwrap();

    if guard.dirty {
        guard.dirty = false;
        recompute_blur_region(states, &mut guard);
    }

    (guard.rects.clone(), guard.capsules.clone())
}

/// Gets the cached blur region for a surface, lazily recomputing if dirty.
#[allow(dead_code)]
pub fn get_cached_blur_region(states: &SurfaceData) -> Option<Arc<Vec<Rectangle<i32, Logical>>>> {
    get_cached_blur_region_with_capsules(states).0
}

fn recompute_blur_region(states: &SurfaceData, inner: &mut CachedBlurRegionInner) {
    let cached = &states.cached_state;

    let rects = if let Some(arc) = &mut inner.rects {
        if Arc::strong_count(arc) > 1 {
            trace!("cloning rects due to non-unique reference");
        }
        arc
    } else {
        inner.rects.insert(Arc::new(Vec::new()))
    };
    let rects = Arc::make_mut(rects);

    if cached.has::<BackgroundEffectSurfaceCachedState>() {
        let mut guard = cached.get::<BackgroundEffectSurfaceCachedState>();
        if let Some(region) = &guard.current().blur_region {
            region_to_non_overlapping_rects(region, rects);
            let capsules = extract_glass_capsules(rects);
            inner.capsules = if capsules.is_empty() {
                None
            } else {
                Some(Arc::new(capsules))
            };
        } else {
            inner.rects = None;
            inner.capsules = None;
        }
        return;
    }

    inner.rects = None;
    inner.capsules = None;
}

fn mark_blur_region_pending_dirty(wl_surface: &WlSurface) {
    let register_hook = with_states(wl_surface, |states| {
        let cache = states
            .data_map
            .get_or_insert_threadsafe(CachedBlurRegionUserData::default);
        let mut guard = cache.0.lock().unwrap();
        guard.pending_dirty = true;

        if guard.hook_registered {
            false
        } else {
            guard.hook_registered = true;
            true
        }
    });

    if register_hook {
        add_post_commit_hook::<State, _>(wl_surface, |_state, _dh, surface| {
            with_states(surface, |states| {
                if let Some(cache) = states.data_map.get::<CachedBlurRegionUserData>() {
                    let mut guard = cache.0.lock().unwrap();
                    if guard.pending_dirty {
                        guard.pending_dirty = false;
                        guard.dirty = true;

                        crate::render_helpers::background_effect::damage_surface(states);
                    }
                } else {
                    error!("unexpected missing CachedBlurRegionUserData");
                }
            });
        });
    }
}

impl ExtBackgroundEffectHandler for State {
    fn capabilities(&self) -> background_effect::Capability {
        background_effect::Capability::Blur
    }

    fn set_blur_region(&mut self, wl_surface: WlSurface, _region: RegionAttributes) {
        mark_blur_region_pending_dirty(&wl_surface);
    }

    fn unset_blur_region(&mut self, wl_surface: WlSurface) {
        mark_blur_region_pending_dirty(&wl_surface);
    }
}
