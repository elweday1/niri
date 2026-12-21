use std::cell::{Cell, Ref, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use sauce_compositor_config::{Color, Config, CornerRadius, GradientInterpolation, WindowRule};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::space::SpaceElement as _;
use smithay::desktop::{PopupKind, PopupManager, Window};
use smithay::output::{self, Output};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource as _;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Serial, Size, Transform};
use smithay::wayland::compositor::{remove_pre_commit_hook, with_states, HookId, SurfaceData};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::xdg::{
    SurfaceCachedState, ToplevelCachedState, ToplevelConfigure, ToplevelSurface,
    XdgToplevelSurfaceData,
};
use smithay::wayland::xdg_toplevel_icon::ToplevelIconCachedState;
use wayland_backend::server::{Credentials, ObjectId};

use super::{ResolvedWindowRules, WindowRef};
use crate::animation::{Animation, Clock};
use crate::handlers::KdeDecorationsModeState;
use crate::layer::mapped::{
    build_popup_shader_element, smoothstep, ClosingPopup, PopupAnimEntry, PopupSnapshot,
};
use crate::layout::{
    ConfigureIntent, InteractiveResizeData, LayoutElement, LayoutElementRenderElement,
    LayoutElementRenderSnapshot, SizingMode,
};
use crate::sauce_render_elements;
use crate::render_helpers::background_effect::{BackdropSnapshot, BackgroundEffectElement};
use crate::render_helpers::border::BorderRenderElement;
use crate::render_helpers::offscreen::OffscreenData;
use crate::render_helpers::primary_gpu_texture::PrimaryGpuTextureRenderElement;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::shaders::{get_or_compile_surface_effect, ProgramType, Shaders};
use crate::render_helpers::snapshot::RenderSnapshot;
use crate::render_helpers::solid_color::{SolidColorBuffer, SolidColorRenderElement};
use crate::render_helpers::surface::{
    push_elements_from_surface_tree, render_snapshot_from_surface_tree,
};
use crate::render_helpers::surface_shader::SurfaceShaderRenderElement;
use crate::render_helpers::texture::{TextureBuffer, TextureRenderElement};
use crate::render_helpers::xray::XrayPos;
use crate::render_helpers::{
    background_effect, render_to_encompassing_texture, BakedBuffer, RenderCtx,
};
use crate::utils::id::IdCounter;
use crate::utils::transaction::Transaction;
use crate::utils::{
    get_credentials_for_surface, send_scale_transform, update_tiled_state,
    with_toplevel_last_uncommitted_configure, with_toplevel_role, with_toplevel_role_and_current,
    ResizeEdge,
};

#[derive(Debug)]
pub struct Mapped {
    pub window: Window,

    /// Unique ID of this `Mapped`.
    id: MappedId,

    /// Credentials of the process that created the Wayland connection.
    credentials: Option<Credentials>,

    /// Pre-commit hook that we have on all mapped toplevel surfaces.
    pre_commit_hook: HookId,

    /// Up-to-date rules.
    rules: ResolvedWindowRules,

    /// Whether the window rules need to be recomputed.
    ///
    /// This is not used in all cases; for example, app ID and title changes recompute the rules
    /// immediately, rather than setting this flag.
    need_to_recompute_rules: bool,

    /// Whether this window needs a configure this loop cycle.
    ///
    /// Certain Wayland requests require a configure in response, like un/fullscreen.
    needs_configure: bool,

    /// Whether this window needs a frame callback.
    ///
    /// We set this after sending a configure to give invisible windows a chance to respond to
    /// resizes immediately, without waiting for a 1 second throttled callback.
    needs_frame_callback: bool,

    /// Data of the offscreen element rendered in place of this window.
    ///
    /// If `None`, then the window is not offscreened.
    offscreen_data: RefCell<Option<OffscreenData>>,

    /// Whether this has an urgent indicator.
    is_urgent: bool,

    /// Whether this window has the keyboard focus.
    is_focused: bool,

    /// Whether this window is the active window in its column.
    is_active_in_column: bool,

    /// Whether this window is floating.
    is_floating: bool,

    /// Whether this floating window is pinned/sticky across workspace switches.
    is_sticky: bool,

    /// Whether this floating window renders above active fullscreen windows.
    above_fullscreen: bool,

    /// Whether this window is currently minimized (stashed out of active layout).
    is_minimized: bool,

    /// Whether this window is a target of a window cast.
    is_window_cast_target: bool,

    /// Whether this window should ignore opacity set through window rules.
    ignore_opacity_window_rule: bool,

    /// Buffer to draw instead of the window when it should be blocked out.
    block_out_buffer: RefCell<SolidColorBuffer>,

    /// The blur config, passed for background effect rendering.
    blur_config: sauce_compositor_config::Blur,

    /// Whether the next configure should be animated, if the configured state changed.
    animate_next_configure: bool,

    /// Serials of commits that should be animated.
    animate_serials: Vec<Serial>,

    /// Snapshot right before an animated commit, without popups.
    animation_snapshot: Option<LayoutElementRenderSnapshot>,

    /// State for the logic to request a size once (for floating windows).
    request_size_once: Option<RequestSizeOnce>,

    /// Transaction that the next configure should take part in, if any.
    transaction_for_next_configure: Option<Transaction>,

    /// Pending transactions that have not been added as blockers for this window yet.
    pending_transactions: Vec<(Serial, Transaction)>,

    /// State of an ongoing interactive resize.
    interactive_resize: Option<InteractiveResize>,

    /// Last time interactive resize was started.
    ///
    /// Used for double-resize-click tracking.
    last_interactive_resize_start: Cell<Option<(Duration, ResizeEdge)>>,

    /// Whether this window is in windowed (fake) fullscreen.
    ///
    /// In this mode, the underlying window is told that it's fullscreen, while keeping it as
    /// a regular, non-fullscreen tile.
    is_windowed_fullscreen: bool,

    /// Whether this window is pending to go to windowed (fake) fullscreen.
    ///
    /// Several places in the layout code assume that is_fullscreen() can flip only on a commit.
    /// Which is something that we do want to flip when changing is_windowed_fullscreen. Flipping
    /// it right away would mean remembering to call layout.update_window() after any operation
    /// that may change is_windowed_fullscreen, which is quite tricky and error-prone, especially
    /// for deeply nested operations.
    ///
    /// It's also not clear what's the best way to go about it. Ideally we'd wait for configure ack
    /// and commit before "committing" to is_windowed_fullscreen, however, since it's not real
    /// Wayland state, we may end up with no Wayland state change to configure at all.
    ///
    /// For example: when the window is in real fullscreen, but its non-fullscreen size matches
    /// its fullscreen size. Then turning on is_windowed_fullscreen will both keep the
    /// fullscreen state, and keep the size (since it matches), resulting in no configure.
    ///
    /// So we work around this by emulating a configure-ack/commit cycle through
    /// is_pending_windowed_fullscreen and uncommitted_windowed_fullscreen. We ensure we send
    /// actual configures in all cases through needs_configure. This can result in unnecessary
    /// configures (like in the example above), but in most cases there will be a configure
    /// anyway to change the Fullscreen state and/or the size. What this gives us is being able
    /// to synchronize our windowed fullscreen state to the real window updates to avoid any
    /// flickering.
    is_pending_windowed_fullscreen: bool,

    /// Pending windowed fullscreen updates.
    ///
    /// These have been "sent" to the window in form of configures, but the window hadn't committed
    /// in response yet.
    uncommitted_windowed_fullscreen: Vec<(Serial, bool)>,

    /// Whether this window is maximized.
    ///
    /// We have to track this ourselves in addition to the Maximized toplevel state in order to
    /// support windowed fullscreen, since in windowed fullscreen the toplevel state is always
    /// Fullscreen. So we need this variable to be able to report accurate sizing mode and pending
    /// sizing mode.
    is_maximized: bool,

    /// Whether this window is pending to be maximized.
    ///
    /// We have to track this ourselves due to windowed fullscreen.
    is_pending_maximized: bool,

    /// Pending maximized updates.
    ///
    /// These have been "sent" to the window in form of configures, but the window hadn't committed
    /// in response yet.
    uncommitted_maximized: Vec<(Serial, bool)>,

    /// Most recent monotonic time when the window had the focus.
    focus_timestamp: Option<Duration>,

    /// Clock for driving popup open/close animations.
    clock: Clock,

    /// Config for XDG popup open/close animations.
    popup_open_anim: sauce_compositor_config::Animation,
    popup_close_anim: sauce_compositor_config::Animation,

    /// Per-popup open animations + cached snapshot for close animations.
    popup_open_anims: RefCell<HashMap<ObjectId, PopupAnimEntry>>,

    /// Active snapshot-based closing popup animations.
    closing_popups: RefCell<Vec<ClosingPopup>>,

    /// Committed `xdg_toplevel_icon_v1` theme icon name, if any.
    toplevel_icon_name: Option<String>,

    /// Committed `xdg_toplevel_icon_v1` pixel buffer (cached at 64px premul ARGB32), if any.
    toplevel_icon_pixels: Option<Arc<crate::utils::icons::IconPixels>>,

    /// Runtime PNG path exported for `toplevel_icon_pixels` so IPC clients (docks/shells) can
    /// render dynamic favicons via `sauce_compositor_ipc::Window.icon_name`.
    toplevel_icon_png_path: Option<std::path::PathBuf>,

    /// Version bumped whenever the toplevel icon changes.
    icon_version: u64,

    /// Whether the surface has pending/new `xdg_toplevel_icon_v1` changes to inspect.
    toplevel_icon_dirty: bool,
}

/// Snapshotted `xdg_toplevel_icon_v1` data attached to a `WlSurface` at `set_icon` time.
#[derive(Debug, Default)]
pub struct SurfaceToplevelIconSnapshot {
    pub inner: std::sync::Mutex<(Option<String>, Option<Arc<crate::utils::icons::IconPixels>>)>,
}

/// Captures the pending `xdg_toplevel_icon_v1` name and SHM pixel buffers immediately when
/// `set_icon` arrives — before clients (such as Chromium/Helium) destroy the temporary
/// `wl_buffer` ahead of the next `wl_surface.commit`.
pub fn snapshot_pending_toplevel_icon(surface: &WlSurface) {
    with_states(surface, |states| {
        let mut guard = states.cached_state.get::<ToplevelIconCachedState>();
        let pending = guard.pending();
        let name = pending.icon_name().map(str::to_string);
        let pixels = crate::utils::icons::extract_shm_icon_pixels(pending.buffers(), 64);
        let slot = states
            .data_map
            .get_or_insert_threadsafe(SurfaceToplevelIconSnapshot::default);
        let mut lock = slot.inner.lock().unwrap();
        // Preserve the last valid icon if a client transiently sends an empty set_icon(nil)
        // (e.g. Chromium/Helium during SPA navigations on sites like YouTube Music).
        if name.is_none() && pixels.is_none() && (lock.0.is_some() || lock.1.is_some()) {
            return;
        }
        *lock = (name, pixels);
    });
}

sauce_render_elements! {
    WindowCastRenderElements<R> => {
        Layout = LayoutElementRenderElement<R>,
        // Blocked-out window with rounded corners.
        Border = BorderRenderElement,
    }
}

static MAPPED_ID_COUNTER: IdCounter = IdCounter::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MappedId(u64);

impl MappedId {
    pub fn next() -> MappedId {
        MappedId(MAPPED_ID_COUNTER.next())
    }

    pub fn get(self) -> u64 {
        self.0
    }

    pub fn specific(id: u64) -> Self {
        Self(id)
    }

    /// Converts the ID to a string that can be used as an identifier in
    /// ext_foreign_toplevel_handle_v1::identifier
    ///
    /// > An identifier is a string that contains up to 32 printable ASCII bytes.
    /// > An identifier must not be an empty string.
    ///
    /// Since the ID is exposed to IPC, it's useful for this conversion to be stable and reversible.
    /// That way, clients can associate a foreign toplevel handle with an IPC window ID.
    ///
    /// We use the decimal representation of the ID, which is up to 20 characters long for u64::MAX.
    /// This is within the 32-character limit, and is nice because it matches up with how `niri msg`
    /// prints the IDs to the console.
    ///
    /// This namespace can be extended in the future, with any non-numeric prefix to disambiguate.
    pub fn to_protocol_identifier(self) -> String {
        format!("{}", self.0)
    }
}

/// Interactive resize state.
#[derive(Debug)]
enum InteractiveResize {
    /// The resize is ongoing.
    Ongoing(InteractiveResizeData),
    /// The resize has stopped and we're waiting to send the last configure.
    WaitingForLastConfigure(InteractiveResizeData),
    /// We had sent the last resize configure and are waiting for the corresponding commit.
    WaitingForLastCommit {
        data: InteractiveResizeData,
        serial: Serial,
    },
}

impl InteractiveResize {
    fn data(&self) -> InteractiveResizeData {
        match self {
            InteractiveResize::Ongoing(data) => *data,
            InteractiveResize::WaitingForLastConfigure(data) => *data,
            InteractiveResize::WaitingForLastCommit { data, .. } => *data,
        }
    }
}

/// Request-size-once logic state.
#[derive(Debug, Clone, Copy)]
enum RequestSizeOnce {
    /// Waiting for configure to be sent with the requested size.
    WaitingForConfigure,
    /// Waiting for the window to commit in response to the configure.
    WaitingForCommit(Serial),
    /// When configuring, use the current window size.
    UseWindowSize,
}

impl Mapped {
    pub fn new(
        window: Window,
        rules: ResolvedWindowRules,
        hook: HookId,
        clock: Clock,
        config: &Config,
    ) -> Self {
        let surface = window.wl_surface().expect("no X11 support");
        let credentials = get_credentials_for_surface(&surface);
        let mut popup_open_anim = config.animations.popup_open.anim;
        popup_open_anim.off |= config.animations.off;
        let mut popup_close_anim = config.animations.popup_close.anim;
        popup_close_anim.off |= config.animations.off;
        let is_sticky = rules.sticky == Some(true);
        let above_fullscreen = rules.above_fullscreen == Some(true);
        let mut rv = Self {
            window,
            id: MappedId::next(),
            credentials,
            pre_commit_hook: hook,
            rules,
            need_to_recompute_rules: false,
            needs_configure: false,
            needs_frame_callback: false,
            offscreen_data: RefCell::new(None),
            is_urgent: false,
            is_focused: false,
            is_active_in_column: true,
            is_floating: false,
            is_sticky,
            above_fullscreen,
            is_minimized: false,
            is_window_cast_target: false,
            ignore_opacity_window_rule: false,
            block_out_buffer: RefCell::new(SolidColorBuffer::new((0., 0.), [0., 0., 0., 1.])),
            blur_config: config.blur,
            animate_next_configure: false,
            animate_serials: Vec::new(),
            animation_snapshot: None,
            request_size_once: None,
            transaction_for_next_configure: None,
            pending_transactions: Vec::new(),
            interactive_resize: None,
            last_interactive_resize_start: Cell::new(None),
            is_windowed_fullscreen: false,
            is_pending_windowed_fullscreen: false,
            uncommitted_windowed_fullscreen: Vec::new(),
            is_maximized: false,
            is_pending_maximized: false,
            uncommitted_maximized: Vec::new(),
            focus_timestamp: None,
            clock,
            popup_open_anim,
            popup_close_anim,
            popup_open_anims: RefCell::new(HashMap::new()),
            closing_popups: RefCell::new(Vec::new()),
            toplevel_icon_name: None,
            toplevel_icon_pixels: None,
            toplevel_icon_png_path: None,
            icon_version: 0,
            toplevel_icon_dirty: true,
        };

        rv.is_maximized = rv.sizing_mode().is_maximized();
        rv.is_pending_maximized = rv.pending_sizing_mode().is_maximized();
        rv.sync_toplevel_icon();

        rv
    }

    pub fn toplevel(&self) -> &ToplevelSurface {
        self.window.toplevel().expect("no X11 support")
    }

    pub fn mark_toplevel_icon_dirty(&mut self) {
        self.toplevel_icon_dirty = true;
    }

    pub fn sync_toplevel_icon_if_dirty(&mut self) -> bool {
        if self.toplevel_icon_dirty {
            self.sync_toplevel_icon()
        } else {
            false
        }
    }

    /// Reads the committed (or snapshotted) `xdg_toplevel_icon_v1` state from the surface and
    /// updates cached icon fields. Returns `true` if the icon changed.
    pub fn sync_toplevel_icon(&mut self) -> bool {
        self.toplevel_icon_dirty = false;
        let surface = self.toplevel().wl_surface();
        let (new_name, new_pixels) = with_states(surface, |states| {
            if let Some(slot) = states.data_map.get::<SurfaceToplevelIconSnapshot>() {
                return slot.inner.lock().unwrap().clone();
            }
            let mut guard = states.cached_state.get::<ToplevelIconCachedState>();
            let current = guard.current();
            let name = current.icon_name().map(str::to_string);
            let pixels = crate::utils::icons::extract_shm_icon_pixels(current.buffers(), 64);
            (name, pixels)
        });

        let name_changed = self.toplevel_icon_name != new_name;
        let pixels_changed = self.toplevel_icon_pixels.is_some() != new_pixels.is_some()
            || match (&self.toplevel_icon_pixels, &new_pixels) {
                (Some(a), Some(b)) => a.width != b.width || a.height != b.height || a.data != b.data,
                _ => false,
            };

        if name_changed || pixels_changed {
            self.toplevel_icon_name = new_name;
            self.toplevel_icon_pixels = new_pixels;
            self.icon_version = self.icon_version.wrapping_add(1);
            if pixels_changed {
                if let Some(old_path) = self.toplevel_icon_png_path.take() {
                    crate::utils::icons::remove_runtime_icon_png(&old_path);
                }
                if let Some(pix) = &self.toplevel_icon_pixels {
                    self.toplevel_icon_png_path = crate::utils::icons::write_icon_pixels_to_runtime_png(
                        self.id.get(),
                        self.icon_version,
                        pix,
                    );
                }
            }
            true
        } else {
            false
        }
    }

    pub fn resolved_icon_name(&self) -> Option<String> {
        let app_id = with_toplevel_role(self.toplevel(), |role| role.app_id.clone());
        self.resolved_icon_name_for_app_id(app_id.as_deref())
    }

    /// Version of `resolved_icon_name` safe to call while `with_toplevel_role` lock is already held.
    pub fn resolved_icon_name_for_app_id(&self, app_id: Option<&str>) -> Option<String> {
        if let Some(name) = &self.toplevel_icon_name {
            return Some(name.clone());
        }
        if let Some(path) = &self.toplevel_icon_png_path {
            return Some(path.to_string_lossy().into_owned());
        }
        app_id.and_then(crate::utils::icons::lookup_icon_name_for_app_id)
    }

    /// Recomputes the resolved window rules and returns whether they changed.
    pub fn recompute_window_rules(&mut self, rules: &[WindowRule], is_at_startup: bool) -> bool {
        self.need_to_recompute_rules = false;

        let new_rules = ResolvedWindowRules::compute(rules, WindowRef::Mapped(self), is_at_startup);
        if new_rules == self.rules {
            return false;
        }

        // If the opacity window rule no longer makes the window semitransparent, reset the ignore
        // flag to reduce surprises down the line.
        if !new_rules.opacity.is_some_and(|o| o < 1.) {
            self.ignore_opacity_window_rule = false;
        }

        self.rules = new_rules;
        true
    }

    pub fn recompute_window_rules_if_needed(
        &mut self,
        rules: &[WindowRule],
        is_at_startup: bool,
    ) -> bool {
        if !self.need_to_recompute_rules {
            return false;
        }

        self.recompute_window_rules(rules, is_at_startup)
    }

    pub fn set_needs_configure(&mut self) {
        self.needs_configure = true;
    }

    pub fn id(&self) -> MappedId {
        self.id
    }

    pub fn credentials(&self) -> Option<&Credentials> {
        self.credentials.as_ref()
    }

    pub fn offscreen_data(&self) -> Ref<'_, Option<OffscreenData>> {
        self.offscreen_data.borrow()
    }

    pub fn is_focused(&self) -> bool {
        self.is_focused
    }

    pub fn is_active_in_column(&self) -> bool {
        self.is_active_in_column
    }

    pub fn is_floating(&self) -> bool {
        self.is_floating
    }

    pub fn is_sticky(&self) -> bool {
        self.is_sticky
    }

    pub fn set_sticky(&mut self, sticky: bool) {
        self.is_sticky = sticky;
    }

    pub fn above_fullscreen(&self) -> bool {
        self.above_fullscreen
    }

    pub fn set_above_fullscreen(&mut self, above: bool) {
        self.above_fullscreen = above;
    }

    pub fn is_minimized(&self) -> bool {
        self.is_minimized
    }

    pub fn set_minimized(&mut self, minimized: bool) {
        self.is_minimized = minimized;
    }

    pub fn is_window_cast_target(&self) -> bool {
        self.is_window_cast_target
    }

    pub fn toggle_ignore_opacity_window_rule(&mut self) {
        self.ignore_opacity_window_rule = !self.ignore_opacity_window_rule;
    }

    pub fn set_is_focused(&mut self, is_focused: bool) {
        if self.is_focused == is_focused {
            return;
        }

        self.is_focused = is_focused;
        self.is_urgent = false;
        self.need_to_recompute_rules = true;
    }

    pub fn set_is_window_cast_target(&mut self, value: bool) {
        if self.is_window_cast_target == value {
            return;
        }

        self.is_window_cast_target = value;
        self.need_to_recompute_rules = true;
    }

    /// Renders a snapshot of the window without popups.
    fn render_snapshot(&self, renderer: &mut GlesRenderer) -> LayoutElementRenderSnapshot {
        let _span = tracy_client::span!("Mapped::render_snapshot");

        let size = self.size().to_f64();

        let mut buffer = self.block_out_buffer.borrow_mut();
        buffer.resize(size);
        let blocked_out_contents = vec![BakedBuffer {
            buffer: buffer.clone(),
            location: Point::from((0., 0.)),
            src: None,
            dst: None,
        }];

        let buf_pos = self.window.geometry().loc.upscale(-1).to_f64();

        let mut contents = vec![];

        let surface = self.toplevel().wl_surface();
        render_snapshot_from_surface_tree(renderer, surface, buf_pos, &mut contents);

        RenderSnapshot {
            contents,
            contents_with_blocked_out_bg: None,
            blocked_out_contents,
            block_out_from: self.rules().block_out_from,
            size,
            texture: Default::default(),
            texture_with_blocked_out_bg: Default::default(),
            blocked_out_texture: Default::default(),
        }
    }

    pub fn should_animate_commit(&mut self, commit_serial: Serial) -> bool {
        let mut should_animate = false;
        self.animate_serials.retain_mut(|serial| {
            if commit_serial.is_no_older_than(serial) {
                should_animate = true;
                false
            } else {
                true
            }
        });
        should_animate
    }

    pub fn store_animation_snapshot(&mut self, renderer: &mut GlesRenderer) {
        self.animation_snapshot = Some(self.render_snapshot(renderer));
    }

    pub fn take_pending_transaction(&mut self, commit_serial: Serial) -> Option<Transaction> {
        let mut rv = None;

        // Pending transactions are appended in order by serial, so we can loop from the start
        // until we hit a serial that is too new.
        while let Some((serial, _)) = self.pending_transactions.first() {
            // In this loop, we will complete the transaction corresponding to the commit, as well
            // as all transactions corresponding to previous serials. This can happen when we
            // request resizes too quickly, and the surface only responds to the last one.
            //
            // Note that in this case, completing the previous transactions can result in an
            // inconsistent visual state, if another window is waiting for this window to assume a
            // specific size (in a previous transaction), which is now different (in this commit).
            //
            // However, there isn't really a good way to deal with that. We cannot cancel any
            // transactions because we need to keep sending frame callbacks, and cancelling a
            // transaction will make the corresponding frame callbacks get lost, and the window
            // will hang.
            //
            // This is why resize throttling (implemented separately) is important: it prevents
            // visually inconsistent states by way of never having more than one transaction in
            // flight.
            if commit_serial.is_no_older_than(serial) {
                let (_, transaction) = self.pending_transactions.remove(0);
                // Previous transaction is dropped here, signaling completion.
                rv = Some(transaction);
            } else {
                break;
            }
        }

        rv
    }

    pub fn last_interactive_resize_start(&self) -> &Cell<Option<(Duration, ResizeEdge)>> {
        &self.last_interactive_resize_start
    }

    pub fn render_for_screen_cast<R: NiriRenderer>(
        &self,
        ctx: RenderCtx<R>,
        scale: Scale<f64>,
        push: &mut dyn FnMut(WindowCastRenderElements<R>),
    ) {
        let bbox = self.window.bbox_with_popups().to_physical_precise_up(scale);

        let has_border_shader = BorderRenderElement::has_shader(ctx.renderer);
        let radius = self.geometry_corner_radius();
        let window_size = self
            .size()
            .to_f64()
            .to_physical_precise_round(scale)
            .to_logical(scale);
        let radius = radius.fit_to(window_size.w as f32, window_size.h as f32);
        let location = self.window.geometry().loc.to_f64() - bbox.loc.to_logical(scale);

        let use_border = |elem| {
            if let LayoutElementRenderElement::SolidColor(elem) = &elem {
                // In this branch we're rendering a blocked-out window with a solid color. We need
                // to render it with a rounded corner shader even if clip_to_geometry is false,
                // because in this case we're assuming that the unclipped window CSD already has
                // corners rounded to the user-provided radius, so our blocked-out rendering should
                // match that radius.
                if radius != CornerRadius::default() && has_border_shader {
                    let geo = elem.geo();
                    return BorderRenderElement::new(
                        geo.size,
                        Rectangle::from_size(geo.size),
                        GradientInterpolation::default(),
                        Color::from_color32f(elem.color()),
                        Color::from_color32f(elem.color()),
                        0.,
                        Rectangle::from_size(geo.size),
                        0.,
                        radius,
                        scale.x as f32,
                        1.,
                    )
                    .with_location(geo.loc)
                    .into();
                }
            }

            WindowCastRenderElements::from(elem)
        };

        self.render(ctx, location, scale, 1., XrayPos::default(), &mut |elem| {
            push(use_border(elem))
        });
    }

    pub fn get_focus_timestamp(&self) -> Option<Duration> {
        self.focus_timestamp
    }

    pub fn set_focus_timestamp(&mut self, timestamp: Duration) {
        self.focus_timestamp.replace(timestamp);
    }

    pub fn send_frame<T, F>(
        &mut self,
        output: &Output,
        time: T,
        throttle: Option<Duration>,
        mut primary_scan_out_output: F,
    ) where
        T: Into<Duration>,
        F: FnMut(&WlSurface, &SurfaceData) -> Option<Output> + Copy,
    {
        let needs_frame_callback = self.needs_frame_callback;
        self.needs_frame_callback = false;

        let should_send = move |surface: &WlSurface, states: &SurfaceData| {
            // Let primary_scan_out_output() run its logic and update internal state.
            if let Some(output) = primary_scan_out_output(surface, states) {
                return Some(output);
            }

            // Send unconditionally to all surfaces if the window needs a surface callback.
            needs_frame_callback.then(|| output.clone())
        };
        self.window.send_frame(output, time, throttle, should_send);
    }

    pub fn update_tiled_state(&self, prefer_no_csd: bool) {
        update_tiled_state(self.toplevel(), prefer_no_csd, self.rules.tiled_state);
    }

    pub fn is_windowed_fullscreen(&self) -> bool {
        self.is_windowed_fullscreen
    }

    pub fn set_urgent(&mut self, urgent: bool) {
        if self.is_focused && urgent {
            return;
        }

        let changed = self.is_urgent != urgent;
        self.is_urgent = urgent;
        self.need_to_recompute_rules |= changed;
    }

    pub fn is_urgent(&self) -> bool {
        self.is_urgent
    }

    /// Returns the physical bbox needed to fit a screenshot of this window.
    pub fn capture_bbox(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.window.bbox_with_popups().to_physical_precise_up(scale)
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        if let Some(path) = self.toplevel_icon_png_path.take() {
            crate::utils::icons::remove_runtime_icon_png(&path);
        }
        remove_pre_commit_hook(self.toplevel().wl_surface(), &self.pre_commit_hook);
    }
}

impl LayoutElement for Mapped {
    type Id = Window;

    fn id(&self) -> &Self::Id {
        &self.window
    }

    fn update_config(&mut self, blur_config: sauce_compositor_config::Blur) {
        self.blur_config = blur_config;
    }

    fn update_animations(&mut self, animations: &sauce_compositor_config::Animations) {
        self.popup_open_anim = animations.popup_open.anim;
        self.popup_open_anim.off |= animations.off;
        self.popup_close_anim = animations.popup_close.anim;
        self.popup_close_anim.off |= animations.off;
    }

    fn are_popup_animations_ongoing(&self) -> bool {
        self.popup_open_anims
            .borrow()
            .values()
            .any(|entry| !entry.anim.is_done())
            || self
                .closing_popups
                .borrow()
                .iter()
                .any(|closing| !closing.anim.is_done())
    }

    fn title(&self) -> Option<String> {
        with_toplevel_role(self.toplevel(), |role| role.title.clone())
    }

    fn app_id(&self) -> Option<String> {
        with_toplevel_role(self.toplevel(), |role| role.app_id.clone())
    }

    fn icon_name(&self) -> Option<String> {
        self.resolved_icon_name()
    }

    fn icon_pixels(&self, target_px: u32) -> Option<Arc<crate::utils::icons::IconPixels>> {
        let (app_id, title) = with_toplevel_role(self.toplevel(), |role| {
            (role.app_id.clone(), role.title.clone())
        });
        if let Some(pix) = crate::utils::icons::lookup_helium_favicon_pixels(
            app_id.as_deref(),
            title.as_deref(),
            target_px,
        ) {
            return Some(pix);
        }
        if let Some(pix) = &self.toplevel_icon_pixels {
            return Some(pix.clone());
        }
        if let Some(name) = &self.toplevel_icon_name {
            if let Some(pix) = crate::utils::icons::resolve_icon_pixels(name, target_px) {
                return Some(pix);
            }
        }
        if let Some(aid) = app_id.as_deref() {
            if let Some(name) = crate::utils::icons::lookup_icon_name_for_app_id(aid) {
                if let Some(pix) = crate::utils::icons::resolve_icon_pixels(&name, target_px) {
                    return Some(pix);
                }
            }
            if let Some(pix) = crate::utils::icons::resolve_icon_pixels(aid, target_px) {
                return Some(pix);
            }
        }
        None
    }

    fn icon_version(&self) -> u64 {
        self.icon_version
            .wrapping_add(crate::utils::icons::helium_favicons_version())
    }

    fn app_category(&self) -> Option<String> {
        let app_id = with_toplevel_role(self.toplevel(), |role| role.app_id.clone());
        app_id
            .as_deref()
            .and_then(crate::utils::icons::lookup_app_category)
    }

    fn send_close(&self) {
        self.toplevel().send_close();
    }

    fn size(&self) -> Size<i32, Logical> {
        self.window.geometry().size
    }

    fn buf_loc(&self) -> Point<i32, Logical> {
        Point::from((0, 0)) - self.window.geometry().loc
    }

    fn is_in_input_region(&self, point: Point<f64, Logical>) -> bool {
        let surface_local = point + self.window.geometry().loc.to_f64();
        self.window.is_in_input_region(&surface_local)
    }

    fn render_normal<R: NiriRenderer>(
        &self,
        ctx: RenderCtx<R>,
        location: Point<f64, Logical>,
        scale: Scale<f64>,
        alpha: f32,
        push: &mut dyn FnMut(LayoutElementRenderElement<R>),
    ) {
        if ctx.target.should_hide(self.rules.block_out_from) {
            return;
        }

        if ctx.target.should_block_out(self.rules.block_out_from) {
            let mut buffer = self.block_out_buffer.borrow_mut();
            buffer.resize(self.window.geometry().size.to_f64());
            let elem =
                SolidColorRenderElement::from_buffer(&buffer, location, alpha, Kind::Unspecified);
            push(elem.into());
        } else {
            let buf_pos = location - self.window.geometry().loc.to_f64();
            let surface = self.toplevel().wl_surface();
            let mut push = |elem: WaylandSurfaceRenderElement<R>| push(elem.into());
            push_elements_from_surface_tree(
                ctx.renderer,
                surface,
                buf_pos.to_physical_precise_round(scale),
                scale,
                alpha,
                Kind::ScanoutCandidate,
                &mut push,
            )
        }
    }

    fn render_popups<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        location: Point<f64, Logical>,
        scale: Scale<f64>,
        alpha: f32,
        xray_pos: XrayPos,
        push: &mut dyn FnMut(LayoutElementRenderElement<R>),
    ) {
        if ctx.target.should_block_out(self.rules.block_out_from) {
            return;
        }

        let surface = self.toplevel().wl_surface();
        let has_custom_open_shader = Shaders::get(ctx.renderer)
            .program(ProgramType::PopupOpen)
            .is_some();
        let has_custom_close_shader = Shaders::get(ctx.renderer)
            .program(ProgramType::PopupClose)
            .is_some();
        let shader_time = (self.clock.now_unadjusted().as_secs_f64() % 3600.0) as f32;

        let mut active_popup_ids = HashSet::new();

        for (popup, offset) in PopupManager::popups_for_surface(surface) {
            let popup_geo_for_pivot = popup.geometry();
            let (slide_x, slide_y, pivot_rel_x, pivot_rel_y) = if offset.y < 0 {
                (0.0, 8.0, 0.5, 1.0)
            } else if offset.x + popup_geo_for_pivot.size.w <= 0 {
                (8.0, 0.0, 1.0, 0.5)
            } else {
                (0.0, -8.0, 0.5, 0.0)
            };
            let popup_rules = match popup {
                PopupKind::Xdg(_) => self.rules.popups.clone(),
                // IME popups aren't affected by rules for regular popups.
                PopupKind::InputMethod(_) => sauce_compositor_config::ResolvedPopupsRules::default(),
            };
            let base_alpha = match popup {
                PopupKind::Xdg(_) => alpha * popup_rules.opacity.unwrap_or(1.).clamp(0., 1.),
                // IME popups aren't affected by the window opacity.
                PopupKind::InputMethod(_) => 1.,
            };

            let surface = popup.wl_surface();
            let popup_id = surface.id();
            active_popup_ids.insert(popup_id.clone());

            let (progress, clamped_progress, animating, random_seed, needs_snapshot) =
                if matches!(popup, PopupKind::Xdg(_)) {
                    let mut anims = self.popup_open_anims.borrow_mut();
                    let entry = anims.entry(popup_id.clone()).or_insert_with(|| PopupAnimEntry {
                        anim: Animation::new(
                            self.clock.clone(),
                            0.0,
                            1.0,
                            0.0,
                            self.popup_open_anim,
                        ),
                        random_seed: fastrand::f32(),
                        snapshot: None,
                    });
                    let done = entry.anim.is_done();
                    let p = entry.anim.value();
                    let cp = entry.anim.clamped_value().clamp(0.0, 1.0);
                    let geo_sz = popup.geometry().size.to_f64();
                    let want_snap = !self.popup_close_anim.off
                        && done
                        && entry
                            .snapshot
                            .as_ref()
                            .map_or(true, |s| s.geo_size != geo_sz);
                    (p, cp, !done, entry.random_seed, want_snap)
                } else {
                    (1.0, 1.0, false, 0.0, false)
                };

            let popup_geo = popup.geometry();
            let base_geo_loc = location + offset.to_f64();
            let base_geo_size = popup_geo.size.to_f64();
            let base_surface_loc = base_geo_loc - popup_geo.loc.to_f64();
            let surface_off = popup_geo.loc.upscale(-1).to_f64();
            let mut popup_effect = popup_rules.background_effect.clone();
            // Default xray to false for pop-ups since they're always on top of something.
            if popup_effect.xray.is_none() {
                popup_effect.xray = Some(false);
            }
            let popup_radius = popup_rules.geometry_corner_radius.unwrap_or_default();

            if needs_snapshot && base_geo_size.w > 1.0 && base_geo_size.h > 1.0 {
                let mut gles_elems = Vec::new();
                let gles = ctx.as_gles();
                push_elements_from_surface_tree(
                    gles.renderer,
                    surface,
                    base_surface_loc.to_physical_precise_round(scale),
                    scale,
                    1.0,
                    Kind::Unspecified,
                    &mut |elem| gles_elems.push(elem),
                );
                if !gles_elems.is_empty() {
                    if let Ok((tex, _sync, tex_geo)) = render_to_encompassing_texture(
                        gles.renderer,
                        scale,
                        Transform::Normal,
                        Fourcc::Abgr8888,
                        &gles_elems,
                    ) {
                        let buffer = TextureBuffer::from_texture(
                            gles.renderer,
                            tex,
                            scale,
                            Transform::Normal,
                            Vec::new(),
                        );
                        let buffer_loc = tex_geo.loc.to_f64().to_logical(scale);
                        let backdrop = BackdropSnapshot::capture(
                            surface,
                            surface_off,
                            self.blur_config,
                            popup_radius,
                            popup_effect.clone(),
                        );
                        if let Some(entry) = self.popup_open_anims.borrow_mut().get_mut(&popup_id) {
                            let (p_pivot, p_dir) = if offset.y < 0 && offset.y + popup_geo.size.h <= 8 {
                                ((0.5, 1.0), (0.0, 1.0))
                            } else {
                                ((0.5, 0.0), (0.0, -1.0))
                            };
                            entry.snapshot = Some(PopupSnapshot {
                                buffer,
                                buffer_loc,
                                geo_loc: base_geo_loc,
                                geo_size: base_geo_size,
                                base_alpha,
                                pivot_rel: p_pivot,
                                dir: p_dir,
                                backdrop,
                            });
                        }
                    }
                }
            }

            let mut used_custom_open = false;
            if animating && has_custom_open_shader && base_geo_size.w > 1.0 && base_geo_size.h > 1.0
            {
                let mut gles_elems = Vec::new();
                let gles = ctx.as_gles();
                push_elements_from_surface_tree(
                    gles.renderer,
                    surface,
                    base_surface_loc.to_physical_precise_round(scale),
                    scale,
                    1.0,
                    Kind::Unspecified,
                    &mut |elem| gles_elems.push(elem),
                );
                if !gles_elems.is_empty() {
                    if let Ok((tex, _sync, tex_geo)) = render_to_encompassing_texture(
                        gles.renderer,
                        scale,
                        Transform::Normal,
                        Fourcc::Abgr8888,
                        &gles_elems,
                    ) {
                        let buffer_loc = tex_geo.loc.to_f64().to_logical(scale);
                        let (p_pivot, p_dir) = if offset.y < 0 && offset.y + popup_geo.size.h <= 8 {
                            ((0.5, 1.0), (0.0, 1.0))
                        } else {
                            ((0.5, 0.0), (0.0, -1.0))
                        };
                        let elem = build_popup_shader_element(
                            ProgramType::PopupOpen,
                            &tex,
                            buffer_loc,
                            base_geo_loc,
                            base_geo_size,
                            scale,
                            base_alpha,
                            progress,
                            clamped_progress,
                            random_seed,
                            p_pivot,
                            p_dir,
                        );
                        push(LayoutElementRenderElement::Shader(elem));
                        used_custom_open = true;

                        // Seed a close snapshot immediately from the open-animation texture so
                        // closing a popup before its open spring finishes still animates out.
                        if !self.popup_close_anim.off {
                            let need_early_snap = self
                                .popup_open_anims
                                .borrow()
                                .get(&popup_id)
                                .is_some_and(|e| e.snapshot.is_none());
                            if need_early_snap {
                                let buffer = TextureBuffer::from_texture(
                                    gles.renderer,
                                    tex,
                                    scale,
                                    Transform::Normal,
                                    Vec::new(),
                                );
                                let backdrop = BackdropSnapshot::capture(
                                    surface,
                                    surface_off,
                                    self.blur_config,
                                    popup_radius,
                                    popup_effect.clone(),
                                );
                                if let Some(entry) =
                                    self.popup_open_anims.borrow_mut().get_mut(&popup_id)
                                {
                                    entry.snapshot = Some(PopupSnapshot {
                                        buffer,
                                        buffer_loc,
                                        geo_loc: base_geo_loc,
                                        geo_size: base_geo_size,
                                        base_alpha,
                                        pivot_rel: p_pivot,
                                        dir: p_dir,
                                        backdrop,
                                    });
                                }
                            }
                        }

                        // Keep live backdrop blur/glass/custom shader active in lockstep with
                        // the popup open animation instead of popping in after it settles.
                        let anim_scale = (0.93 + 0.07 * progress).max(0.01);
                        let slide_off = Point::from((
                            p_dir.0 * 10.0 * (1.0 - progress),
                            p_dir.1 * 10.0 * (1.0 - progress),
                        ));
                        let pivot_logical: Point<f64, Logical> = Point::from((
                            base_geo_loc.x + base_geo_size.w * p_pivot.0,
                            base_geo_loc.y + base_geo_size.h * p_pivot.1,
                        ));
                        let anim_geo_loc = Point::from((
                            pivot_logical.x + (base_geo_loc.x - pivot_logical.x) * anim_scale,
                            pivot_logical.y + (base_geo_loc.y - pivot_logical.y) * anim_scale,
                        )) + slide_off;
                        let geometry =
                            Rectangle::new(anim_geo_loc, base_geo_size.upscale(anim_scale));
                        let bg_alpha =
                            (base_alpha * smoothstep(0.0, 0.32, clamped_progress as f32))
                                .clamp(0.0, 1.0);
                        let xray_pos = xray_pos.offset(offset.to_f64() + slide_off);
                        background_effect::render_for_tile(
                            ctx.as_gles(),
                            None,
                            geometry,
                            scale.x,
                            false,
                            surface,
                            surface_off,
                            Scale::from(anim_scale),
                            self.blur_config,
                            popup_radius,
                            &popup_effect,
                            false,
                            bg_alpha,
                            shader_time,
                            xray_pos,
                            &mut |elem| push(elem.into()),
                        );
                    }
                }
            }

            if !used_custom_open {
                let anim_t = clamped_progress;
                let inv = 1.0 - anim_t;
                let anim_scale = if animating { 0.94 + 0.06 * anim_t } else { 1.0 };
                let anim_alpha = if animating {
                    (base_alpha * (anim_t as f32 * 2.2).clamp(0.0, 1.0)).clamp(0.0, 1.0)
                } else {
                    base_alpha
                };
                let slide_off = if animating {
                    Point::from((slide_x * inv, slide_y * inv))
                } else {
                    Point::from((0.0, 0.0))
                };

                let shifted_geo_loc = base_geo_loc + slide_off;
                let pivot_logical = Point::from((
                    shifted_geo_loc.x + base_geo_size.w * pivot_rel_x,
                    shifted_geo_loc.y + base_geo_size.h * pivot_rel_y,
                ));
                let pivot_physical = pivot_logical.to_physical_precise_round(scale);
                let surface_loc = shifted_geo_loc - popup_geo.loc.to_f64();

                let popup_surface_effect = (!animating)
                    .then(|| popup_rules.surface_shader.clone())
                    .flatten();
                let popup_surface_program = popup_surface_effect
                    .as_ref()
                    .and_then(|eff| get_or_compile_surface_effect(ctx.renderer, eff));
                let settled_geo = Rectangle::new(base_geo_loc, base_geo_size);

                push_elements_from_surface_tree(
                    ctx.renderer,
                    surface,
                    surface_loc.to_physical_precise_round(scale),
                    scale,
                    anim_alpha,
                    Kind::ScanoutCandidate,
                    &mut |elem| {
                        if animating {
                            let scaled = RescaleRenderElement::from_element(
                                elem,
                                pivot_physical,
                                anim_scale,
                            );
                            push(LayoutElementRenderElement::Rescale(scaled));
                        } else if let (Some(eff), Some(program)) =
                            (&popup_surface_effect, &popup_surface_program)
                        {
                            push(
                                SurfaceShaderRenderElement::new(
                                    elem,
                                    scale,
                                    settled_geo,
                                    program.clone(),
                                    eff.clone(),
                                    popup_radius
                                        .fit_to(base_geo_size.w as f32, base_geo_size.h as f32),
                                    false,
                                    shader_time,
                                    self.is_focused,
                                    self.is_urgent,
                                )
                                .into(),
                            );
                        } else {
                            push(elem.into());
                        }
                    },
                );

                let anim_geo_loc = Point::from((
                    pivot_logical.x + (shifted_geo_loc.x - pivot_logical.x) * anim_scale,
                    pivot_logical.y + (shifted_geo_loc.y - pivot_logical.y) * anim_scale,
                ));
                let geometry = Rectangle::new(anim_geo_loc, base_geo_size.upscale(anim_scale));
                let surface_anim_scale = Scale::from(anim_scale);
                let xray_pos = xray_pos.offset(offset.to_f64() + slide_off);
                background_effect::render_for_tile(
                    ctx.as_gles(),
                    None,
                    geometry,
                    scale.x,
                    false,
                    surface,
                    surface_off,
                    surface_anim_scale,
                    self.blur_config,
                    popup_radius,
                    &popup_effect,
                    false,
                    anim_alpha,
                    shader_time,
                    xray_pos,
                    &mut |elem| push(elem.into()),
                );
            }
        }

        {
            let mut anims = self.popup_open_anims.borrow_mut();
            let mut closing = self.closing_popups.borrow_mut();
            let closed_ids: Vec<ObjectId> = anims
                .keys()
                .filter(|id| !active_popup_ids.contains(*id))
                .cloned()
                .collect();
            for id in closed_ids {
                if let Some(entry) = anims.remove(&id) {
                    if !self.popup_close_anim.off {
                        if let Some(snapshot) = entry.snapshot {
                            closing.push(ClosingPopup {
                                snapshot,
                                anim: Animation::new(
                                    self.clock.clone(),
                                    0.0,
                                    1.0,
                                    0.0,
                                    self.popup_close_anim,
                                ),
                                random_seed: fastrand::f32(),
                            });
                        }
                    }
                }
            }
        }

        {
            let mut closing = self.closing_popups.borrow_mut();
            closing.retain(|c| !c.anim.is_done());
            for c in closing.iter() {
                let progress = c.anim.value();
                let clamped_progress = c.anim.clamped_value().clamp(0.0, 1.0);

                if has_custom_close_shader
                    && c.snapshot.geo_size.w > 1.0
                    && c.snapshot.geo_size.h > 1.0
                {
                    let elem = build_popup_shader_element(
                        ProgramType::PopupClose,
                        c.snapshot.buffer.texture(),
                        c.snapshot.buffer_loc,
                        c.snapshot.geo_loc,
                        c.snapshot.geo_size,
                        scale,
                        c.snapshot.base_alpha,
                        progress,
                        clamped_progress,
                        c.random_seed,
                        c.snapshot.pivot_rel,
                        c.snapshot.dir,
                    );
                    push(LayoutElementRenderElement::Shader(elem));

                    if let Some(backdrop) = &c.snapshot.backdrop {
                        let p = clamped_progress;
                        let close_scale = (1.0 - 0.06 * p).max(0.01);
                        let close_slide =
                            Point::from((c.snapshot.dir.0 * 8.0 * p, c.snapshot.dir.1 * 8.0 * p));
                        let pivot_logical: Point<f64, Logical> = Point::from((
                            c.snapshot.geo_loc.x + c.snapshot.geo_size.w * c.snapshot.pivot_rel.0,
                            c.snapshot.geo_loc.y + c.snapshot.geo_size.h * c.snapshot.pivot_rel.1,
                        ));
                        let anim_geo_loc = Point::from((
                            pivot_logical.x + (c.snapshot.geo_loc.x - pivot_logical.x) * close_scale,
                            pivot_logical.y + (c.snapshot.geo_loc.y - pivot_logical.y) * close_scale,
                        )) + close_slide;
                        let geometry =
                            Rectangle::new(anim_geo_loc, c.snapshot.geo_size.upscale(close_scale));
                        let bg_alpha = (c.snapshot.base_alpha
                            * (1.0 - smoothstep(0.0, 0.82, p as f32)))
                        .clamp(0.0, 1.0);
                        backdrop.render(
                            ctx.as_gles(),
                            None,
                            geometry,
                            scale.x,
                            Scale::from(close_scale),
                            bg_alpha,
                            shader_time,
                            xray_pos.offset(close_slide),
                            &mut |elem| push(elem.into()),
                        );
                    }
                } else {
                    let p = clamped_progress;
                    let close_scale = 1.0 - 0.06 * p;
                    let close_alpha = (c.snapshot.base_alpha * (1.0 - p as f32)).clamp(0.0, 1.0);
                    let (pivot_rel_x, pivot_rel_y) = c.snapshot.pivot_rel;
                    let (dir_x, dir_y) = c.snapshot.dir;
                    let close_slide = Point::from((dir_x * 6.0 * p, dir_y * 6.0 * p));
                    let shifted_geo = c.snapshot.geo_loc + close_slide;
                    let pivot_logical = Point::from((
                        shifted_geo.x + c.snapshot.geo_size.w * pivot_rel_x,
                        shifted_geo.y + c.snapshot.geo_size.h * pivot_rel_y,
                    ));
                    let pivot_physical = pivot_logical.to_physical_precise_round(scale);
                    let tex_elem = PrimaryGpuTextureRenderElement(
                        TextureRenderElement::from_texture_buffer(
                            c.snapshot.buffer.clone(),
                            c.snapshot.buffer_loc + close_slide,
                            close_alpha,
                            None,
                            None,
                            Kind::Unspecified,
                        ),
                    );
                    let scaled =
                        RescaleRenderElement::from_element(tex_elem, pivot_physical, close_scale);
                    push(LayoutElementRenderElement::ClosingPopup(scaled));

                    if let Some(backdrop) = &c.snapshot.backdrop {
                        let anim_geo_loc = Point::from((
                            pivot_logical.x + (shifted_geo.x - pivot_logical.x) * close_scale,
                            pivot_logical.y + (shifted_geo.y - pivot_logical.y) * close_scale,
                        ));
                        let geometry =
                            Rectangle::new(anim_geo_loc, c.snapshot.geo_size.upscale(close_scale));
                        backdrop.render(
                            ctx.as_gles(),
                            None,
                            geometry,
                            scale.x,
                            Scale::from(close_scale),
                            close_alpha,
                            shader_time,
                            xray_pos.offset(close_slide),
                            &mut |elem| push(elem.into()),
                        );
                    }
                }
            }
        }
    }

    fn render_background_effect(
        &self,
        ctx: RenderCtx<GlesRenderer>,
        geometry: Rectangle<f64, Logical>,
        scale: f64,
        clip_to_geometry: bool,
        surface_anim_scale: Scale<f64>,
        radius: CornerRadius,
        xray_pos: XrayPos,
        push: &mut dyn FnMut(BackgroundEffectElement),
    ) {
        let should_block_out = ctx.target.should_block_out(self.rules.block_out_from);
        let shader_time = (self.clock.now_unadjusted().as_secs_f64() % 3600.0) as f32;
        background_effect::render_for_tile(
            ctx,
            None,
            geometry,
            scale,
            clip_to_geometry,
            self.toplevel().wl_surface(),
            self.buf_loc().to_f64(),
            surface_anim_scale,
            self.blur_config,
            radius,
            &self.rules.background_effect,
            should_block_out,
            1.0,
            shader_time,
            xray_pos,
            push,
        );
    }

    fn request_size(
        &mut self,
        size: Size<i32, Logical>,
        mode: SizingMode,
        animate: bool,
        transaction: Option<Transaction>,
    ) {
        // Going into real fullscreen resets windowed fullscreen.
        if mode == SizingMode::Fullscreen {
            self.is_pending_windowed_fullscreen = false;

            if self.is_windowed_fullscreen {
                // Make sure we receive a commit to update self.is_windowed_fullscreen to false
                // later on.
                self.needs_configure = true;
            }
        }

        self.is_pending_maximized = mode == SizingMode::Maximized;
        if self.is_maximized != self.is_pending_maximized {
            // Make sure we receive a commit to update self.is_maximized later on.
            self.needs_configure = true;
        }

        let changed = self.toplevel().with_pending_state(|state| {
            let changed = state.size != Some(size);
            state.size = Some(size);

            if mode.is_fullscreen() || self.is_pending_windowed_fullscreen {
                state.states.set(xdg_toplevel::State::Fullscreen);
                state.states.unset(xdg_toplevel::State::Maximized);
            } else if mode.is_maximized() {
                state.states.unset(xdg_toplevel::State::Fullscreen);
                state.states.set(xdg_toplevel::State::Maximized);
            } else {
                state.states.unset(xdg_toplevel::State::Fullscreen);
                state.states.unset(xdg_toplevel::State::Maximized);
            }

            changed
        });

        if changed && animate {
            self.animate_next_configure = true;
        }

        self.request_size_once = None;

        // Store the transaction regardless of whether the size changed. This is because with 3+
        // windows in a column, the size may change among windows 1 and 2 and then right away among
        // windows 2 and 3, and we want all windows 1, 2 and 3 to use the last transaction, rather
        // than window 1 getting stuck with the previous transaction that is immediately released
        // by 2.
        if let Some(transaction) = transaction {
            self.transaction_for_next_configure = Some(transaction);
        }
    }

    fn request_size_once(&mut self, size: Size<i32, Logical>, animate: bool) {
        // Assume that when calling this function, the window is going floating, so it can no
        // longer participate in any transactions with other windows.
        self.transaction_for_next_configure = None;

        self.is_pending_maximized = false;
        if self.is_maximized != self.is_pending_maximized {
            // Make sure we receive a commit to update self.is_maximized later on.
            self.needs_configure = true;
        }

        // If our last requested size already matches the size we want to request-once, clear the
        // size request right away. However, we must also check if we're unfullscreening, because
        // in that case the window itself will restore its previous size upon receiving a (0, 0)
        // configure, whereas what we potentially want is to unfullscreen the window into its
        // fullscreen size.
        let already_sent = with_toplevel_last_uncommitted_configure(self.toplevel(), |configure| {
            let ToplevelConfigure { state, serial } = configure?;

            let same_size = state.size.unwrap_or_default() == size;
            let has_fullscreen = state.states.contains(xdg_toplevel::State::Fullscreen);
            let same_fullscreen = has_fullscreen == self.is_pending_windowed_fullscreen;
            let has_maximized = state.states.contains(xdg_toplevel::State::Maximized);
            let same_maximized = !has_maximized;
            (same_size && same_fullscreen && same_maximized).then_some(*serial)
        });

        if let Some(serial) = already_sent {
            let current_serial = with_states(self.toplevel().wl_surface(), |states| {
                states
                    .cached_state
                    .get::<ToplevelCachedState>()
                    .current()
                    .last_acked
                    .as_ref()
                    .map(|c| c.serial)
            });
            if let Some(current_serial) = current_serial {
                // God this triple negative...
                if !current_serial.is_no_older_than(&serial) {
                    // We have already sent a request for the new size, but the surface has not
                    // committed in response yet, so we will wait for that commit.
                    self.request_size_once = Some(RequestSizeOnce::WaitingForCommit(serial));
                } else {
                    // We have already sent a request for the new size, and the surface has
                    // committed in response, so we will start using the current size right away.
                    self.request_size_once = Some(RequestSizeOnce::UseWindowSize);
                }
            } else {
                warn!("no current serial; did the surface not ack the initial configure?");
                self.request_size_once = Some(RequestSizeOnce::UseWindowSize);
            };
            return;
        }

        let changed = self.toplevel().with_pending_state(|state| {
            let changed = state.size != Some(size);
            state.size = Some(size);
            if !self.is_pending_windowed_fullscreen {
                state.states.unset(xdg_toplevel::State::Fullscreen);
            }
            state.states.unset(xdg_toplevel::State::Maximized);
            changed
        });

        if changed && animate {
            self.animate_next_configure = true;
        }

        self.request_size_once = Some(RequestSizeOnce::WaitingForConfigure);
    }

    fn min_size(&self) -> Size<i32, Logical> {
        let min_size = with_states(self.toplevel().wl_surface(), |state| {
            let mut guard = state.cached_state.get::<SurfaceCachedState>();
            guard.current().min_size
        });

        self.rules.apply_min_size(min_size)
    }

    fn max_size(&self) -> Size<i32, Logical> {
        let max_size = with_states(self.toplevel().wl_surface(), |state| {
            let mut guard = state.cached_state.get::<SurfaceCachedState>();
            guard.current().max_size
        });

        self.rules.apply_max_size(max_size)
    }

    fn is_wl_surface(&self, wl_surface: &WlSurface) -> bool {
        self.toplevel().wl_surface() == wl_surface
    }

    fn set_preferred_scale_transform(&self, scale: output::Scale, transform: Transform) {
        self.window.with_surfaces(|surface, data| {
            send_scale_transform(surface, data, scale, transform);
        });
    }

    fn has_ssd(&self) -> bool {
        let toplevel = self.toplevel();
        let mode = self
            .toplevel()
            .with_committed_state(|current| current.and_then(|s| s.decoration_mode));

        match mode {
            Some(zxdg_toplevel_decoration_v1::Mode::ServerSide) => true,
            // Check KDE decorations when XDG are not in use.
            None => with_states(toplevel.wl_surface(), |states| {
                states
                    .data_map
                    .get::<KdeDecorationsModeState>()
                    .map(KdeDecorationsModeState::is_server)
                    == Some(true)
            }),
            _ => false,
        }
    }

    fn output_enter(&self, output: &Output) {
        let overlap = Rectangle::from_size(Size::from((i32::MAX, i32::MAX)));
        self.window.output_enter(output, overlap)
    }

    fn output_leave(&self, output: &Output) {
        self.window.output_leave(output)
    }

    fn set_offscreen_data(&self, data: Option<OffscreenData>) {
        let Some(data) = data else {
            self.offscreen_data.replace(None);
            return;
        };

        let mut offscreen_data = self.offscreen_data.borrow_mut();
        match &mut *offscreen_data {
            None => {
                *offscreen_data = Some(data);
            }
            Some(existing) => {
                // Replace the id, amend existing element states. This is necessary to handle
                // multiple layers of offscreen (e.g. resize animation + alpha animation).
                existing.id = data.id;
                existing.states.states.extend(data.states.states);
            }
        }
    }

    fn is_urgent(&self) -> bool {
        self.is_urgent
    }

    fn is_focused(&self) -> bool {
        self.is_focused
    }

    fn is_sticky(&self) -> bool {
        self.is_sticky
    }

    fn above_fullscreen(&self) -> bool {
        self.above_fullscreen
    }

    fn is_minimized(&self) -> bool {
        self.is_minimized
    }

    fn set_activated(&mut self, active: bool) {
        let changed = self.toplevel().with_pending_state(|state| {
            if active {
                state.states.set(xdg_toplevel::State::Activated)
            } else {
                state.states.unset(xdg_toplevel::State::Activated)
            }
        });
        self.need_to_recompute_rules |= changed;
    }

    fn set_active_in_column(&mut self, active: bool) {
        let changed = self.is_active_in_column != active;
        self.is_active_in_column = active;
        self.need_to_recompute_rules |= changed;
    }

    fn set_floating(&mut self, floating: bool) {
        let changed = self.is_floating != floating;
        self.is_floating = floating;
        self.need_to_recompute_rules |= changed;
    }

    fn set_bounds(&self, bounds: Size<i32, Logical>) {
        self.toplevel().with_pending_state(|state| {
            state.bounds = Some(bounds);
        });
    }

    fn configure_intent(&self) -> ConfigureIntent {
        let _span =
            trace_span!("configure_intent", surface = ?self.toplevel().wl_surface().id()).entered();

        if self.needs_configure {
            trace!("the window needs_configure");
            return ConfigureIntent::ShouldSend;
        }

        with_toplevel_role_and_current(self.toplevel(), |attributes, current_committed| {
            if let Some(server_pending) = &attributes.server_pending {
                let current_server = attributes.current_server_state();
                if *server_pending != current_server {
                    // Something changed. Check if the only difference is the size, and if the
                    // current server size matches the current committed size.
                    let mut current_server_same_size = current_server.clone();
                    current_server_same_size.size = server_pending.size;
                    if current_server_same_size == *server_pending {
                        // Only the size changed. Check if the window committed our previous size
                        // request.
                        let Some(current_committed) = current_committed else {
                            error!("mapped must have had initial commit");
                            return ConfigureIntent::ShouldSend;
                        };

                        if current_committed.size == current_server.size {
                            // The window had committed for our previous size change, so we can
                            // change the size again.
                            trace!(
                                "current size matches server size: {:?}",
                                current_committed.size
                            );
                            ConfigureIntent::CanSend
                        } else {
                            // The window had not committed for our previous size change yet. Since
                            // nothing else changed, do not send the new size request yet. This
                            // throttling is done because some clients do not batch size requests,
                            // leading to bad behavior with very fast input devices (i.e. a 1000 Hz
                            // mouse). This throttling also helps interactive resize transactions
                            // preserve visual consistency.
                            trace!("throttling resize");
                            ConfigureIntent::Throttled
                        }
                    } else {
                        // Something else changed other than the size; send it.
                        trace!("something changed other than the size");
                        ConfigureIntent::ShouldSend
                    }
                } else {
                    // Nothing changed since the last configure.
                    ConfigureIntent::NotNeeded
                }
            } else {
                // Nothing changed since the last configure.
                ConfigureIntent::NotNeeded
            }
        })
    }

    fn send_pending_configure(&mut self) {
        let toplevel = self.toplevel();
        let _span =
            trace_span!("send_pending_configure", surface = ?toplevel.wl_surface().id()).entered();

        // If the window needs a configure, send it regardless.
        let has_pending_changes = self.needs_configure
            || with_toplevel_role(self.toplevel(), |role| {
                // Check for pending changes manually to account for RequestSizeOnce::UseWindowSize.
                if role.server_pending.is_none() {
                    return false;
                }

                let current_server_size = role.current_server_state().size;
                let server_pending = role.server_pending.as_mut().unwrap();

                // With UseWindowSize, we do not consider size-only changes, because we will
                // request the current window size and do not expect it to actually change.
                if let Some(RequestSizeOnce::UseWindowSize) = self.request_size_once {
                    server_pending.size = current_server_size;
                }

                let server_pending = role.server_pending.as_ref().unwrap();
                *server_pending != role.current_server_state()
            });

        if has_pending_changes {
            // If needed, replace the pending size with the current window size.
            if let Some(RequestSizeOnce::UseWindowSize) = self.request_size_once {
                let size = self.window.geometry().size;
                toplevel.with_pending_state(|state| {
                    state.size = Some(size);
                });
            }

            let serial = toplevel.send_configure();
            trace!(?serial, "sending configure");

            self.needs_configure = false;

            // Send the window a frame callback unconditionally to let it respond to size changes
            // and such immediately, even when it's hidden. This especially matters for cases like
            // tabbed columns which compute their width based on all windows in the column, even
            // hidden ones.
            self.needs_frame_callback = true;

            if self.animate_next_configure {
                self.animate_serials.push(serial);
            }

            if let Some(transaction) = self.transaction_for_next_configure.take() {
                self.pending_transactions.push((serial, transaction));
            }

            self.interactive_resize = match self.interactive_resize.take() {
                Some(InteractiveResize::WaitingForLastConfigure(data)) => {
                    Some(InteractiveResize::WaitingForLastCommit { data, serial })
                }
                x => x,
            };

            if let Some(RequestSizeOnce::WaitingForConfigure) = self.request_size_once {
                self.request_size_once = Some(RequestSizeOnce::WaitingForCommit(serial));
            }

            // If is_pending_windowed_fullscreen changed compared to the last value that we "sent"
            // to the window, store the configure serial.
            let last_sent_windowed_fullscreen = self
                .uncommitted_windowed_fullscreen
                .last()
                .map(|(_, value)| *value)
                .unwrap_or(self.is_windowed_fullscreen);
            if last_sent_windowed_fullscreen != self.is_pending_windowed_fullscreen {
                self.uncommitted_windowed_fullscreen
                    .push((serial, self.is_pending_windowed_fullscreen));
            }

            // If is_pending_maximized changed compared to the last value that we "sent" to the
            // window, store the configure serial.
            let last_sent_maximized = self
                .uncommitted_maximized
                .last()
                .map(|(_, value)| *value)
                .unwrap_or(self.is_maximized);
            if last_sent_maximized != self.is_pending_maximized {
                self.uncommitted_maximized
                    .push((serial, self.is_pending_maximized));
            }
        } else {
            self.interactive_resize = match self.interactive_resize.take() {
                // We probably started and stopped resizing in the same loop cycle without anything
                // changing.
                Some(InteractiveResize::WaitingForLastConfigure { .. }) => None,
                x => x,
            };
        }

        self.animate_next_configure = false;
        self.transaction_for_next_configure = None;
    }

    fn sizing_mode(&self) -> SizingMode {
        if self.is_windowed_fullscreen {
            return if self.is_maximized {
                SizingMode::Maximized
            } else {
                SizingMode::Normal
            };
        }

        self.toplevel().with_committed_state(|state| {
            // This must always be Some() for mapped windows. However, this function is called on
            // the code path when removing a just-unmapped window in the commit handler, at which
            // point state is already None.
            let Some(state) = state else {
                return SizingMode::Normal;
            };

            if state.states.contains(xdg_toplevel::State::Fullscreen) {
                SizingMode::Fullscreen
            } else if state.states.contains(xdg_toplevel::State::Maximized) {
                SizingMode::Maximized
            } else {
                SizingMode::Normal
            }
        })
    }

    fn pending_sizing_mode(&self) -> SizingMode {
        if self.is_pending_windowed_fullscreen {
            return if self.is_pending_maximized {
                SizingMode::Maximized
            } else {
                SizingMode::Normal
            };
        }

        self.toplevel().with_pending_state(|state| {
            if state.states.contains(xdg_toplevel::State::Fullscreen) {
                SizingMode::Fullscreen
            } else if state.states.contains(xdg_toplevel::State::Maximized) {
                SizingMode::Maximized
            } else {
                SizingMode::Normal
            }
        })
    }

    fn is_ignoring_opacity_window_rule(&self) -> bool {
        self.ignore_opacity_window_rule
    }

    fn requested_size(&self) -> Option<Size<i32, Logical>> {
        self.toplevel().with_pending_state(|state| state.size)
    }

    fn expected_size(&self) -> Option<Size<i32, Logical>> {
        // We can only use current size if it's not maximized or fullscreen.
        let current_size = (self.sizing_mode().is_normal()).then(|| self.window.geometry().size);

        // Check if we should be using the current window size.
        //
        // This branch can be useful (give different result than the logic below) in this example
        // case:
        //
        // 1. We request_size_once a size change.
        // 2. We send a second configure requesting a state change.
        // 3. The window acks and commits-to the first configure but not the second, with a
        //    different size.
        //
        // In this case self.request_size_once will already flip to UseWindowSize and this branch
        // will return the window's own new size, but the logic below would see an uncommitted size
        // change and return our size.
        if let Some(RequestSizeOnce::UseWindowSize) = self.request_size_once {
            return current_size;
        }

        let pending = with_states(self.toplevel().wl_surface(), |states| {
            let role = states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .unwrap()
                .lock()
                .unwrap();

            // If we have a server-pending size change that we haven't sent yet, use that size.
            let server_pending = role.server_pending.as_ref()?;

            let current_server = role.current_server_state();
            if server_pending.size != current_server.size {
                return Some((
                    server_pending.size.unwrap_or_default(),
                    server_pending
                        .states
                        .contains(xdg_toplevel::State::Fullscreen),
                    server_pending
                        .states
                        .contains(xdg_toplevel::State::Maximized),
                ));
            }

            None
        })
        .or_else(|| {
            with_toplevel_last_uncommitted_configure(self.toplevel(), |configure| {
                // If we have a sent-but-not-committed-to size, use that.
                let ToplevelConfigure { state, .. } = configure?;

                Some((
                    state.size.unwrap_or_default(),
                    state.states.contains(xdg_toplevel::State::Fullscreen),
                    state.states.contains(xdg_toplevel::State::Maximized),
                ))
            })
        });

        if let Some((mut size, fullscreen, maximized)) = pending {
            // If the pending change is maximized or fullscreen, we can't use that size.
            //
            // Pending windowed fullscreen is good (means not real fullscreen), unless it's also
            // pending maximized (means maximized windowed fullscreen, so maximized size, bad).
            if maximized
                || (fullscreen
                    && (!self.is_pending_windowed_fullscreen || self.is_pending_maximized))
            {
                return None;
            }

            // If some component of the pending size is zero, substitute it with the current window
            // size. But only if the current size is not fullscreen.
            if size.w == 0 {
                size.w = current_size?.w;
            }
            if size.h == 0 {
                size.h = current_size?.h;
            }

            Some(size)
        } else {
            // No pending size, return the current size if it's non-fullscreen.
            current_size
        }
    }

    fn is_windowed_fullscreen(&self) -> bool {
        self.is_windowed_fullscreen
    }

    fn is_pending_windowed_fullscreen(&self) -> bool {
        self.is_pending_windowed_fullscreen
    }

    fn request_windowed_fullscreen(&mut self, value: bool) {
        if self.is_pending_windowed_fullscreen == value {
            return;
        }

        self.is_pending_windowed_fullscreen = value;

        // Set the fullscreen state to match.
        //
        // When going from windowed to real fullscreen, we'll use request_size() which will set the
        // fullscreen state back.
        self.toplevel().with_pending_state(|state| {
            if value {
                state.states.set(xdg_toplevel::State::Fullscreen);
                state.states.unset(xdg_toplevel::State::Maximized);
            } else {
                state.states.unset(xdg_toplevel::State::Fullscreen);

                if self.is_pending_maximized {
                    state.states.set(xdg_toplevel::State::Maximized);
                }
            }
        });

        // Make sure we receive a commit later to update self.is_windowed_fullscreen.
        self.needs_configure = true;
    }

    fn is_child_of(&self, parent: &Self) -> bool {
        self.toplevel().parent().as_ref() == Some(parent.toplevel().wl_surface())
    }

    fn refresh(&self) {
        self.window.refresh();
    }

    fn rules(&self) -> &ResolvedWindowRules {
        &self.rules
    }

    fn take_animation_snapshot(&mut self) -> Option<LayoutElementRenderSnapshot> {
        self.animation_snapshot.take()
    }

    fn set_interactive_resize(&mut self, data: Option<InteractiveResizeData>) {
        self.toplevel().with_pending_state(|state| {
            if data.is_some() {
                state.states.set(xdg_toplevel::State::Resizing);
            } else {
                state.states.unset(xdg_toplevel::State::Resizing);
            }
        });

        if let Some(data) = data {
            self.interactive_resize = Some(InteractiveResize::Ongoing(data));
        } else {
            self.interactive_resize = match self.interactive_resize.take() {
                Some(InteractiveResize::Ongoing(data)) => {
                    Some(InteractiveResize::WaitingForLastConfigure(data))
                }
                x => x,
            }
        }
    }

    fn cancel_interactive_resize(&mut self) {
        self.set_interactive_resize(None);
        self.interactive_resize = None;
    }

    fn interactive_resize_data(&self) -> Option<InteractiveResizeData> {
        Some(self.interactive_resize.as_ref()?.data())
    }

    fn on_commit(&mut self, commit_serial: Serial) {
        if let Some(InteractiveResize::WaitingForLastCommit { serial, .. }) =
            &self.interactive_resize
        {
            if commit_serial.is_no_older_than(serial) {
                self.interactive_resize = None;
            }
        }

        if let Some(RequestSizeOnce::WaitingForCommit(serial)) = &self.request_size_once {
            if commit_serial.is_no_older_than(serial) {
                self.request_size_once = Some(RequestSizeOnce::UseWindowSize);
            }
        }

        // "Commit" our "acked" pending windowed fullscreen state.
        self.uncommitted_windowed_fullscreen
            .retain_mut(|(serial, value)| {
                if commit_serial.is_no_older_than(serial) {
                    self.is_windowed_fullscreen = *value;
                    false
                } else {
                    true
                }
            });

        // "Commit" our "acked" pending maximized state.
        self.uncommitted_maximized.retain_mut(|(serial, value)| {
            if commit_serial.is_no_older_than(serial) {
                self.is_maximized = *value;
                false
            } else {
                true
            }
        });
    }
}
