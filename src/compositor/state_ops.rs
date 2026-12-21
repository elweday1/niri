use super::*;

impl State {
    pub fn new(
        config: Config,
        event_loop: LoopHandle<'static, State>,
        stop_signal: LoopSignal,
        display: Display<State>,
        headless: bool,
        create_wayland_socket: bool,
        is_session_instance: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let _span = tracy_client::span!("State::new");

        let config = Rc::new(RefCell::new(config));

        let has_display = env::var_os("WAYLAND_DISPLAY").is_some()
            || env::var_os("WAYLAND_SOCKET").is_some()
            || env::var_os("DISPLAY").is_some();

        let mut backend = if headless {
            let headless = Headless::new();
            Backend::Headless(headless)
        } else if has_display {
            let winit = Winit::new(config.clone(), event_loop.clone())?;
            Backend::Winit(winit)
        } else {
            let tty = Tty::new(config.clone(), event_loop.clone())
                .context("error initializing the TTY backend")?;
            Backend::Tty(tty)
        };

        let mut niri = Niri::new(
            config.clone(),
            event_loop,
            stop_signal,
            display,
            &backend,
            create_wayland_socket,
            is_session_instance,
        );
        backend.init(&mut niri);

        let mut state = Self { backend, niri };

        // Load the xkb_file config option if set by the user.
        state.load_xkb_file();
        // Initialize some IPC server state.
        state.ipc_keyboard_layouts_changed();
        // Focus the default monitor if set by the user.
        state.focus_default_monitor();

        Ok(state)
    }

    pub fn refresh_and_flush_clients(&mut self) {
        let _span = tracy_client::span!("State::refresh_and_flush_clients");

        self.refresh();

        // Advance animations to the current time (not target render time) before rendering outputs
        // in order to clear completed animations and render elements. Even if we're not rendering,
        // it's good to advance every now and then so the workspace clean-up and animations don't
        // build up (the 1 second frame callback timer will call this line).
        self.niri.advance_animations();

        self.niri.redraw_queued_outputs(&mut self.backend);

        {
            let _span = tracy_client::span!("flush_clients");
            self.niri.display_handle.flush_clients().unwrap();
        }

        #[cfg(feature = "dbus")]
        self.niri.update_locked_hint();

        // Clear the time so it's fetched afresh next iteration.
        self.niri.clock.clear();
        self.niri.pointer_inactivity_timer_got_reset = false;
        self.niri.notified_activity_this_iteration = false;
    }

    // We monitor both libinput and logind: libinput is always there (including without DBus), but
    // it misses some switch events (e.g. after unsuspend) on some systems.
    pub fn set_lid_closed(&mut self, is_closed: bool) {
        if self.niri.is_lid_closed == is_closed {
            return;
        }

        debug!("laptop lid {}", if is_closed { "closed" } else { "opened" });
        self.niri.is_lid_closed = is_closed;
        self.backend.on_output_config_changed(&mut self.niri);
    }

    fn refresh(&mut self) {
        let _span = tracy_client::span!("State::refresh");

        // Handle commits for surfaces whose blockers cleared this cycle. This should happen before
        // layout.refresh() since this is where these surfaces handle commits.
        self.notify_blocker_cleared();

        // These should be called periodically, before flushing the clients.
        self.niri.popups.cleanup();
        self.refresh_popup_grab();
        self.update_keyboard_focus();

        // Should be called before refresh_layout() because that one will refresh other window
        // states and then send a pending configure.
        self.niri.refresh_window_states();

        // Needs to be called after updating the keyboard focus.
        self.niri.refresh_layout();
        self.niri.refresh_column_chromes();

        self.niri.cursor_manager.check_cursor_image_surface_alive();
        self.niri.refresh_pointer_outputs();
        self.niri.global_space.refresh();
        self.niri.refresh_idle_inhibit();
        self.refresh_pointer_contents();
        foreign_toplevel::refresh(self);
        ext_workspace::refresh(self);
        self.refresh_image_copy_capture();
        self.niri.refresh_image_copy_cursor_sessions();

        #[cfg(feature = "xdp-gnome-screencast")]
        self.niri.refresh_mapped_cast_outputs();
        // Should happen before refresh_window_rules(), but after anything that can start or stop
        // screencasts.
        self.niri.refresh_mapped_cast_window_rules();
        self.ipc_refresh_casts();

        self.niri.refresh_window_rules();
        self.refresh_ipc_outputs();
        self.ipc_refresh_layout();
        self.ipc_refresh_keyboard_layout_index();
        self.ipc_refresh_touchpad();

        // Needs to be called after updating the keyboard focus.
        #[cfg(feature = "dbus")]
        self.niri.refresh_a11y();
    }

    /// Stop sessions whose source is gone and sync buffer constraints. Runs as
    /// part of every refresh so constraints are correct before redrawing and so
    /// missing sources aren't missed.
    pub fn refresh_image_copy_capture(&mut self) {
        if self.niri.image_copy_sessions.is_empty()
            && self.niri.image_copy_cursor_sessions.is_empty()
        {
            return;
        }

        let _span = tracy_client::span!("State::refresh_image_copy_capture");

        // Dropping a session sends `stopped` and fails all of its pending frames.
        fn live_output(niri: &Niri, source: &ImageCaptureSource) -> Option<Output> {
            image_copy_capture_impl::source_output(source)
                .filter(|output| niri.output_state.contains_key(output))
        }

        let mut sessions = mem::take(&mut self.niri.image_copy_sessions);
        sessions.retain_mut(|s| {
            use image_copy_capture_impl::{output_capture_constraints, window_capture_constraints};

            let source = s.session.source();

            // This runs once per event loop iteration, and building the full
            // constraints is expensive. We only compare the size, so a change
            // in the dmabuf formats or device alone doesn't matter to us here
            // (and if it does, polling is not the way to check for it).
            let constraints = if let Some(id) = image_copy_capture_impl::source_mapped_id(&source) {
                let Some((mapped, o)) = self.niri.find_mapped_output_by_id(id) else {
                    // The window was closed.
                    return false;
                };
                let Some(output) = o else {
                    // All outputs are gone, but the window is there, so the stream will resume once
                    // an output reappears.
                    return true;
                };
                if !self.niri.output_state.contains_key(output) {
                    return false;
                }
                let scale = Scale::from(output.current_scale().fractional_scale());
                let size = mapped.capture_bbox(scale).size;
                let size = Size::<i32, BufferCoords>::from((size.w, size.h));
                if s.session
                    .current_constraints()
                    .is_some_and(|c| c.size == size)
                {
                    // The constraints match.
                    return true;
                }

                let render_node = self.backend.primary_render_node();
                self.backend.with_primary_renderer(|renderer| {
                    window_capture_constraints(renderer, render_node, mapped, output)
                })
            } else if let Some(output) = live_output(&self.niri, &source) {
                let Some(mode) = output.current_mode() else {
                    return false;
                };
                let size = Size::<i32, BufferCoords>::from((mode.size.w, mode.size.h));
                if s.session.current_constraints().map(|c| c.size) == Some(size) {
                    return true;
                }

                // The size changed, so build the full constraints and send them to the client
                // below.
                let render_node = self.backend.primary_render_node();
                self.backend
                    .with_primary_renderer(|renderer| {
                        output_capture_constraints(renderer, render_node, &output)
                    })
                    .flatten()
            } else {
                return false;
            };
            let Some(constraints) = constraints else {
                return false;
            };

            // Cannot capture a frame for outdated constraints, so fail it
            // before sending the new constraints (otherwise clients which
            // re-negotiate on failure may miss the new `done`).
            if let Some(frame) = s.pending_frame.take() {
                frame.fail(CaptureFailureReason::BufferConstraints);
            }
            s.session.update_constraints(constraints);

            true
        });
        // This shouldn't be possible since sessions are only added from the
        // ImageCopyCaptureHandler callbacks, which run in dispatch_clients()
        // (i.e., not in here), but append just in case it ever changes...
        if !self.niri.image_copy_sessions.is_empty() {
            error!("session added while refreshing image-copy-capture sessions");
            sessions.append(&mut self.niri.image_copy_sessions);
        }
        self.niri.image_copy_sessions = sessions;

        // Cursor session constraints are refreshed in render_cursor_for_capture().
        let mut cursor_sessions = mem::take(&mut self.niri.image_copy_cursor_sessions);
        cursor_sessions.retain(|s| {
            let source = s.session.source();

            if let Some(id) = image_copy_capture_impl::source_mapped_id(&source) {
                self.niri.find_mapped_output_by_id(id).is_some()
            } else {
                live_output(&self.niri, &source).is_some()
            }
        });
        // This shouldn't be possible since sessions are only added from the
        // ImageCopyCaptureHandler callbacks, which run in dispatch_clients()
        // (i.e., not in here), but append just in case it ever changes...
        if !self.niri.image_copy_cursor_sessions.is_empty() {
            error!("session added while refreshing image-copy-capture sessions");
            cursor_sessions.append(&mut self.niri.image_copy_cursor_sessions);
        }
        self.niri.image_copy_cursor_sessions = cursor_sessions;

        // Don't leak dead sessions (they take memory and smithay scans them
        // every time).
        self.niri.image_copy_capture_state.cleanup();
    }

    fn notify_blocker_cleared(&mut self) {
        let dh = self.niri.display_handle.clone();
        while let Ok(client) = self.niri.blocker_cleared_rx.try_recv() {
            trace!("calling blocker_cleared");
            self.client_compositor_state(&client)
                .blocker_cleared(self, &dh);
        }
    }

    pub fn move_cursor(&mut self, location: Point<f64, Logical>) {
        let mut under = match self.niri.pointer_visibility {
            PointerVisibility::Disabled => PointContents::default(),
            _ => self.niri.contents_under(location),
        };

        // Disable the hidden pointer if the contents underneath have changed.
        if !self.niri.pointer_visibility.is_visible() && self.niri.pointer_contents != under {
            self.niri.pointer_visibility = PointerVisibility::Disabled;

            // When setting PointerVisibility::Hidden together with pointer contents changing,
            // we can change straight to nothing to avoid one frame of hover. Notably, this can
            // be triggered through warp-mouse-to-focus combined with hide-when-typing.
            under = PointContents::default();
        }

        self.niri.pointer_contents.clone_from(&under);

        let pointer = &self.niri.seat.get_pointer().unwrap();
        pointer.motion(
            self,
            under.surface,
            &MotionEvent {
                location,
                serial: SERIAL_COUNTER.next_serial(),
                time: InputTime::now(),
            },
        );
        pointer.frame(self);

        self.niri.maybe_activate_pointer_constraint();

        // We do not show the pointer on programmatic or keyboard movement.

        // FIXME: granular
        self.niri.queue_redraw_all();
    }

    /// Moves cursor within the specified rectangle, only adjusting coordinates if needed.
    fn move_cursor_to_rect(&mut self, rect: Rectangle<f64, Logical>, mode: CenterCoords) -> bool {
        let pointer = &self.niri.seat.get_pointer().unwrap();
        let cur_loc = pointer.current_location();
        let x_in_bound = cur_loc.x >= rect.loc.x && cur_loc.x <= rect.loc.x + rect.size.w;
        let y_in_bound = cur_loc.y >= rect.loc.y && cur_loc.y <= rect.loc.y + rect.size.h;

        let p = match mode {
            CenterCoords::Separately => {
                if x_in_bound && y_in_bound {
                    return false;
                } else if y_in_bound {
                    // adjust x
                    Point::from((rect.loc.x + rect.size.w / 2.0, cur_loc.y))
                } else if x_in_bound {
                    // adjust y
                    Point::from((cur_loc.x, rect.loc.y + rect.size.h / 2.0))
                } else {
                    // adjust x and y
                    center_f64(rect)
                }
            }
            CenterCoords::Both => {
                if x_in_bound && y_in_bound {
                    return false;
                } else {
                    // adjust x and y
                    center_f64(rect)
                }
            }
            CenterCoords::BothAlways => center_f64(rect),
        };

        self.move_cursor(p);
        true
    }

    pub fn move_cursor_to_focused_tile(&mut self, mode: CenterCoords) -> bool {
        if !self.niri.keyboard_focus.is_layout() {
            return false;
        }

        if self.niri.tablet_cursor_location.is_some() {
            return false;
        }

        let Some(output) = self.niri.layout.active_output() else {
            return false;
        };
        let monitor = self.niri.layout.monitor_for_output(output).unwrap();

        let mut rv = false;
        let rect = monitor.active_window_visual_rectangle();

        if let Some(rect) = rect {
            let output_geo = self.niri.global_space.output_geometry(output).unwrap();
            let mut rect = rect;
            rect.loc += output_geo.loc.to_f64();
            rv = self.move_cursor_to_rect(rect, mode);
        }

        rv
    }

    pub fn focus_default_monitor(&mut self) {
        // Our default target is the first output in sorted order.
        let Some(mut target) = self.niri.sorted_outputs.first().cloned() else {
            // No outputs are connected.
            return;
        };

        let config = self.niri.config.borrow();
        for config in &config.outputs.0 {
            if !config.focus_at_startup {
                continue;
            }
            if let Some(output) = self.niri.output_by_name_match(&config.name) {
                target = output.clone();
                break;
            }
        }
        drop(config);

        self.niri.layout.focus_output(&target);
        self.move_cursor_to_output(&target);
    }

    /// Focus a specific window, taking care of a potential active output change and cursor
    /// warp.
    pub fn focus_window(&mut self, window: &Window) {
        let active_output = self.niri.layout.active_output().cloned();

        self.niri.layout.activate_window(window);

        let new_active = self.niri.layout.active_output().cloned();
        if new_active != active_output {
            if !self.maybe_warp_cursor_to_focus_centered() {
                self.move_cursor_to_output(&new_active.unwrap());
            }
        } else {
            self.maybe_warp_cursor_to_focus();
        }

        // FIXME: granular
        self.niri.queue_redraw_all();
    }

    pub fn maybe_warp_cursor_to_focus(&mut self) -> bool {
        let focused = match self.niri.config.borrow().input.warp_mouse_to_focus {
            None => return false,
            Some(inner) => match inner.mode {
                None => CenterCoords::Separately,
                Some(WarpMouseToFocusMode::CenterXy) => CenterCoords::Both,
                Some(WarpMouseToFocusMode::CenterXyAlways) => CenterCoords::BothAlways,
            },
        };
        self.move_cursor_to_focused_tile(focused)
    }

    pub fn maybe_warp_cursor_to_focus_centered(&mut self) -> bool {
        let focused = match self.niri.config.borrow().input.warp_mouse_to_focus {
            None => return false,
            Some(inner) => match inner.mode {
                None => CenterCoords::Both,
                Some(WarpMouseToFocusMode::CenterXy) => CenterCoords::Both,
                Some(WarpMouseToFocusMode::CenterXyAlways) => CenterCoords::BothAlways,
            },
        };
        self.move_cursor_to_focused_tile(focused)
    }

    pub fn refresh_pointer_contents(&mut self) {
        // Don't move the mouse pointer while the user is interacting with the tablet, as it causes
        // unwanted jumps for the client.
        if self.niri.tablet_cursor_location.is_some() {
            return;
        }

        let _span = tracy_client::span!("Niri::refresh_pointer_contents");

        let pointer = &self.niri.seat.get_pointer().unwrap();
        let location = pointer.current_location();

        if !self.niri.is_locked() {
            // Don't refresh cursor focus during transitions.
            if let Some((output, _)) = self.niri.output_under(location) {
                let monitor = self.niri.layout.monitor_for_output(output).unwrap();
                if monitor.are_transitions_ongoing() {
                    return;
                }
            }
        }

        if !self.update_pointer_contents() {
            return;
        }

        pointer.frame(self);

        // Pointer motion from a surface to nothing triggers a cursor change to default, which
        // means we may need to redraw.

        // FIXME: granular
        self.niri.queue_redraw_all();
    }

    pub fn update_pointer_contents(&mut self) -> bool {
        let _span = tracy_client::span!("Niri::update_pointer_contents");

        let pointer = &self.niri.seat.get_pointer().unwrap();
        let location = pointer.current_location();
        let mut under = match self.niri.pointer_visibility {
            PointerVisibility::Disabled => PointContents::default(),
            _ => self.niri.contents_under(location),
        };

        // We're not changing the global cursor location here, so if the contents did not change,
        // then nothing changed.
        if self.niri.pointer_contents == under {
            return false;
        }

        // Disable the hidden pointer if the contents underneath have changed.
        if !self.niri.pointer_visibility.is_visible() {
            self.niri.pointer_visibility = PointerVisibility::Disabled;

            // When setting PointerVisibility::Hidden together with pointer contents changing,
            // we can change straight to nothing to avoid one frame of hover. Notably, this can
            // be triggered through warp-mouse-to-focus combined with hide-when-typing.
            under = PointContents::default();
            if self.niri.pointer_contents == under {
                return false;
            }
        }

        self.niri.pointer_contents.clone_from(&under);

        pointer.motion(
            self,
            under.surface,
            &MotionEvent {
                location,
                serial: SERIAL_COUNTER.next_serial(),
                time: InputTime::now(),
            },
        );

        self.niri.maybe_activate_pointer_constraint();

        true
    }

    pub fn move_cursor_to_output(&mut self, output: &Output) {
        let geo = self.niri.global_space.output_geometry(output).unwrap();
        self.move_cursor(center(geo).to_f64());
    }

    pub fn refresh_popup_grab(&mut self) {
        if let Some(grab) = &mut self.niri.popup_grab {
            if grab.grab.has_ended() {
                self.niri.popup_grab = None;
            }
        }
    }

    pub fn dismiss_popup_grab_for_surface(
        &mut self,
        surface: Option<&WlSurface>,
        serial: smithay::utils::Serial,
        time: InputTime,
    ) {
        let Some(grab) = self.niri.popup_grab.as_mut() else {
            return;
        };

        if grab.grab.has_ended() {
            self.niri.popup_grab = None;
            return;
        }

        let same_client = surface.is_some_and(|s| {
            grab.grab
                .current_grab()
                .is_some_and(|current| current.id().same_client_as(&s.id()))
        });
        if same_client {
            return;
        }

        trace!(
            "touch/tablet press outside popup grab client (surface {:?}), ungrabbing",
            surface
        );

        let grab = self.niri.popup_grab.take().unwrap();
        let mut popup_grab = grab.grab;
        let grab_serial = popup_grab.serial();
        let prev_serial = popup_grab.previous_serial();

        popup_grab.ungrab(PopupUngrabStrategy::All);

        if grab.has_keyboard_grab {
            let keyboard = self.niri.seat.get_keyboard().unwrap();
            if keyboard.has_grab(grab_serial)
                || prev_serial.is_some_and(|s| keyboard.has_grab(s))
            {
                keyboard.unset_grab(self);
            }
        }

        let pointer = self.niri.seat.get_pointer().unwrap();
        if pointer.has_grab(grab_serial) || prev_serial.is_some_and(|s| pointer.has_grab(s)) {
            pointer.unset_grab(self, serial, time);
        }

        self.niri.queue_redraw_all();
    }

    pub fn update_keyboard_focus(&mut self) {
        // Clean up on-demand layer surface focus if necessary.
        if let Some(surface) = &self.niri.layer_shell_on_demand_focus {
            // Still alive and has on-demand interactivity.
            let mut good = surface.alive()
                && surface.cached_state().keyboard_interactivity
                    == wlr_layer::KeyboardInteractivity::OnDemand;

            if let Some(mapped) = self.niri.mapped_layer_surfaces.get(surface) {
                // Check if it moved to the overview backdrop.
                if mapped.place_within_backdrop() {
                    good = false;
                }
            } else {
                // The layer surface is alive but it got unmapped.
                good = false;
            }

            if !good {
                self.niri.layer_shell_on_demand_focus = None;
            }
        }

        // Compute the current focus.
        let focus = if self.niri.is_locked() {
            KeyboardFocus::LockScreen {
                surface: self.niri.lock_surface_focus(),
            }
        } else if let Some(output) = self.niri.layout.active_output() {
            let mon = self.niri.layout.monitor_for_output(output).unwrap();
            let layers = layer_map_for_output(output);

            // Explicitly check for layer-shell popup grabs here, our keyboard focus will stay on
            // the root layer surface while it has grabs.
            let layer_grab = self.niri.popup_grab.as_ref().and_then(|g| {
                layers
                    .layer_for_surface(&g.root, WindowSurfaceType::TOPLEVEL)
                    .and_then(|l| l.can_receive_keyboard_focus().then(|| (&g.root, l.layer())))
            });
            let grab_on_layer = |layer: Layer| {
                layer_grab
                    .and_then(move |(s, l)| if l == layer { Some(s.clone()) } else { None })
                    .map(|surface| KeyboardFocus::LayerShell { surface })
            };

            let layout_focus = || {
                self.niri
                    .layout
                    .focus()
                    .map(|win| win.toplevel().wl_surface().clone())
                    .map(|surface| KeyboardFocus::Layout {
                        surface: Some(surface),
                    })
            };

            let excl_focus_on_layer = |layer| {
                layers.layers_on(layer).rev().find_map(|surface| {
                    if surface.cached_state().keyboard_interactivity
                        != wlr_layer::KeyboardInteractivity::Exclusive
                    {
                        return None;
                    }

                    let mapped = self.niri.mapped_layer_surfaces.get(surface)?;
                    if mapped.place_within_backdrop() {
                        return None;
                    }

                    let surface = surface.wl_surface().clone();
                    Some(KeyboardFocus::LayerShell { surface })
                })
            };

            let on_d_focus_on_layer = |layer| {
                layers.layers_on(layer).rev().find_map(|surface| {
                    let is_on_demand_surface =
                        Some(surface) == self.niri.layer_shell_on_demand_focus.as_ref();
                    is_on_demand_surface
                        .then(|| surface.wl_surface().clone())
                        .map(|surface| KeyboardFocus::LayerShell { surface })
                })
            };

            // Prefer exclusive focus on a layer, then check on-demand focus.
            let focus_on_layer =
                |layer| excl_focus_on_layer(layer).or_else(|| on_d_focus_on_layer(layer));

            let is_overview_open = self.niri.layout.is_overview_open();

            let mut surface = grab_on_layer(Layer::Overlay);

            if mon.render_above_top_layer() {
                surface = surface.or_else(|| focus_on_layer(Layer::Overlay));
                surface = surface.or_else(layout_focus);
                surface = surface.or_else(|| focus_on_layer(Layer::Background));
            } else {
                surface = surface.or_else(|| grab_on_layer(Layer::Top));

                if !is_overview_open {
                    surface = surface.or_else(|| grab_on_layer(Layer::Bottom));
                    surface = surface.or_else(|| grab_on_layer(Layer::Background));
                }

                surface = surface.or_else(|| focus_on_layer(Layer::Overlay));
                surface = surface.or_else(|| focus_on_layer(Layer::Top));

                if is_overview_open {
                    surface = Some(surface.unwrap_or(KeyboardFocus::Overview));
                }

                surface = surface.or_else(|| on_d_focus_on_layer(Layer::Bottom));
                surface = surface.or_else(|| on_d_focus_on_layer(Layer::Background));
                surface = surface.or_else(layout_focus);

                // Bottom and background layers can only receive exclusive focus when there are no
                // layout windows.
                surface = surface.or_else(|| excl_focus_on_layer(Layer::Bottom));
                surface = surface.or_else(|| excl_focus_on_layer(Layer::Background));
            }

            surface.unwrap_or(KeyboardFocus::Layout { surface: None })
        } else {
            KeyboardFocus::Layout { surface: None }
        };

        let keyboard = self.niri.seat.get_keyboard().unwrap();
        if self.niri.keyboard_focus != focus {
            trace!(
                "keyboard focus changed from {:?} to {:?}",
                self.niri.keyboard_focus,
                focus
            );

            // Tell the windows their new focus state for window rule purposes.
            if let KeyboardFocus::Layout {
                surface: Some(surface),
            } = &self.niri.keyboard_focus
            {
                if let Some((mapped, _)) = self.niri.layout.find_window_and_output_mut(surface) {
                    mapped.set_is_focused(false);
                }
            }
            if let KeyboardFocus::Layout {
                surface: Some(surface),
            } = &focus
            {
                if let Some((mapped, _)) = self.niri.layout.find_window_and_output_mut(surface) {
                    mapped.set_is_focused(true);

                    // If `mapped` does not have a focus timestamp, then the window is newly
                    // created/mapped and a timestamp is unconditionally created.
                    //
                    // If `mapped` already has a timestamp only update it after the focus lock-in
                    // period has gone by without the focus having elsewhere.
                    let stamp = get_monotonic_time();

                    let debounce = self.niri.config.borrow().recent_windows.debounce_ms;
                    let debounce = Duration::from_millis(u64::from(debounce));

                    if mapped.get_focus_timestamp().is_none() || debounce.is_zero() {
                        mapped.set_focus_timestamp(stamp);
                    } else {
                        let timer = Timer::from_duration(debounce);

                        let focus_token = self
                            .niri
                            .event_loop
                            .insert_source(timer, move |_, _, state| {
                                state.niri.mru_apply_keyboard_commit();
                                TimeoutAction::Drop
                            })
                            .unwrap();
                        if let Some(PendingMruCommit { token, .. }) =
                            self.niri.pending_mru_commit.replace(PendingMruCommit {
                                id: mapped.id(),
                                token: focus_token,
                                stamp,
                            })
                        {
                            self.niri.event_loop.remove(token);
                        }
                    }
                }
            }

            if let Some(grab) = self.niri.popup_grab.as_mut() {
                if grab.has_keyboard_grab && Some(&grab.root) != focus.surface() {
                    trace!(
                        "grab root {:?} is not the new focus {:?}, ungrabbing",
                        grab.root,
                        focus
                    );

                    grab.grab.ungrab(PopupUngrabStrategy::All);
                    keyboard.unset_grab(self);
                    self.niri.seat.get_pointer().unwrap().unset_grab(
                        self,
                        SERIAL_COUNTER.next_serial(),
                        InputTime::now(),
                    );
                    self.niri.popup_grab = None;
                }
            }

            if self.niri.config.borrow().input.keyboard.track_layout == TrackLayout::Window {
                let current_layout = keyboard.with_xkb_state(self, |context| {
                    let xkb = context.xkb().lock().unwrap();
                    xkb.active_layout()
                });

                let mut new_layout = current_layout;
                // Store the currently active layout for the surface.
                if let Some(current_focus) = self.niri.keyboard_focus.surface() {
                    with_states(current_focus, |data| {
                        let cell = data
                            .data_map
                            .get_or_insert::<Cell<KeyboardLayout>, _>(Cell::default);
                        cell.set(current_layout);
                    });
                }

                if let Some(focus) = focus.surface() {
                    new_layout = with_states(focus, |data| {
                        let cell = data.data_map.get_or_insert::<Cell<KeyboardLayout>, _>(|| {
                            // The default layout is effectively the first layout in the
                            // keymap, so use it for new windows.
                            Cell::new(KeyboardLayout::default())
                        });
                        cell.get()
                    });
                }
                if new_layout != current_layout && focus.surface().is_some() {
                    keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
                    keyboard.with_xkb_state(self, |mut context| {
                        context.set_layout(new_layout);
                    });
                }
            }

            self.niri.keyboard_focus.clone_from(&focus);
            keyboard.set_focus(self, focus.into_surface(), SERIAL_COUNTER.next_serial());

            // FIXME: can be more granular.
            self.niri.queue_redraw_all();
        }
    }

    /// Loads the xkb keymap from a file config setting.
    fn set_xkb_file_content(&mut self, keymap: String) -> anyhow::Result<()> {
        let keyboard = self.niri.seat.get_keyboard().unwrap();
        let restore = self.keyboard_state_to_restore();

        keyboard
            .set_keymap_from_string(self, keymap)
            .context("failed to set keymap")?;
        self.niri.virtual_keyboard_keymap = None;
        self.niri.configured_keymap = None;
        self.restore_keyboard_state(restore);

        Ok(())
    }

    fn load_xkb_file(&mut self) {
        let xkb_file = self.niri.config.borrow().input.keyboard.xkb.file.clone();
        if let Some(XkbFile(Some(keymap))) = xkb_file {
            if let Err(err) = self.set_xkb_file_content(keymap) {
                warn!("error loading xkb_file: {err:?}");
            }
        }
    }

    pub fn set_xkb_config(&mut self, xkb: XkbConfig) {
        let keyboard = self.niri.seat.get_keyboard().unwrap();
        let restore = self.keyboard_state_to_restore();
        if let Err(err) = keyboard.set_xkb_config(self, xkb) {
            warn!("error updating xkb config: {err:?}");
            return;
        }
        self.niri.virtual_keyboard_keymap = None;
        self.niri.configured_keymap = None;
        self.restore_keyboard_state(restore);
    }

    /// Returns the keyboard state to restore after replacing the seat's keymap (which resets it).
    ///
    /// When switching back from a virtual keyboard's keymap, this is the state from before it was
    /// activated. Otherwise, only Num Lock is carried over.
    pub fn keyboard_state_to_restore(&self) -> SavedKeyboardState {
        match &self.niri.virtual_keyboard_keymap {
            Some(active) => active.saved,
            None => {
                let keyboard = self.niri.seat.get_keyboard().unwrap();
                SavedKeyboardState {
                    num_lock: Some(keyboard.modifier_state().num_lock),
                    ..Default::default()
                }
            }
        }
    }

    /// Returns the current keyboard state that gets reset by replacing the seat's keymap.
    pub fn current_keyboard_state(&mut self) -> SavedKeyboardState {
        let keyboard = self.niri.seat.get_keyboard().unwrap();
        let mods = keyboard.modifier_state();
        let layout = keyboard.with_xkb_state(self, |context| {
            context.xkb().lock().unwrap().active_layout()
        });
        SavedKeyboardState {
            layout: Some(layout),
            caps_lock: Some(mods.caps_lock),
            num_lock: Some(mods.num_lock),
        }
    }

    pub fn restore_keyboard_state(&mut self, state: SavedKeyboardState) {
        let keyboard = self.niri.seat.get_keyboard().unwrap();

        let mut mods = keyboard.modifier_state();
        let mut mods_changed = false;
        if let Some(caps_lock) = state.caps_lock {
            if mods.caps_lock != caps_lock {
                mods.caps_lock = caps_lock;
                mods_changed = true;
            }
        }
        if let Some(num_lock) = state.num_lock {
            if mods.num_lock != num_lock {
                mods.num_lock = num_lock;
                mods_changed = true;
            }
        }
        if mods_changed {
            keyboard.set_modifier_state(mods);
            // set_modifier_state() doesn't update the LED state of physical keyboards.
            self.update_keyboard_leds(keyboard.led_state());
            // set_modifier_state() doesn't tell the focused client on its own.
            keyboard.advertise_modifier_state(self);
        }

        // set_modifier_state() can reset the layout, so restore it afterwards.
        if let Some(layout) = state.layout {
            keyboard.with_xkb_state(self, |mut context| {
                let (exists, current) = {
                    let xkb = context.xkb().lock().unwrap();
                    (xkb.layouts().any(|l| l == layout), xkb.active_layout())
                };
                if exists && current != layout {
                    context.set_layout(layout);
                }
            });
        }
    }

    pub fn update_keyboard_leds(&mut self, led_state: LedState) {
        let keyboards = self
            .niri
            .devices
            .iter()
            .filter(|device| device.has_capability(input::DeviceCapability::Keyboard))
            .cloned();

        for mut keyboard in keyboards {
            keyboard.led_update(led_state.into());
        }
    }

    /// Loads the configured keymap (xkb file, xkb config, or locale1's) onto the seat, replacing a
    /// virtual keyboard's if there is one.
    pub fn load_configured_keymap(&mut self) {
        let mut xkb = self.niri.config.borrow().input.keyboard.xkb.clone();
        let mut set_xkb_config = true;

        if let Some(XkbFile(Some(keymap))) = xkb.file.take() {
            if let Err(err) = self.set_xkb_file_content(keymap) {
                warn!("error loading xkb_file: {err:?}");
            } else {
                set_xkb_config = false;
            }
        }

        if set_xkb_config {
            // If xkb is unset in the niri config, use settings from locale1.
            if xkb == Xkb::default() {
                trace!("using xkb from locale1");
                xkb = self.niri.xkb_from_locale1.clone().unwrap_or_default();
            }

            self.set_xkb_config(xkb.to_xkb_config());
        }

        self.ipc_keyboard_layouts_changed();
    }

    pub fn current_compositor_state(&self) -> &sauce_compositor_ipc::CompositorState {
        self.niri
            .preview_state
            .as_ref()
            .unwrap_or(&self.niri.committed_state)
    }

    pub fn apply_state_patch(
        &mut self,
        patch: sauce_compositor_ipc::StatePatch,
    ) -> Result<(), String> {
        let base = self.current_compositor_state();
        let next = base.apply_patch(&patch)?;
        let config = Config::from_compositor_state(&next).map_err(|e| e.0)?;
        // Validate any shader slots in the patched state before mutating live state.
        for (&slot, spec) in &next.shaders.slots {
            // Backdrop may carry blur tuning uniforms only (no custom GLSL source/path).
            if slot == sauce_compositor_ipc::ShaderSlot::Backdrop
                && spec.source.is_none()
                && spec.path.is_none()
            {
                spec.validate()?;
                continue;
            }
            if let Err(err) = crate::render_helpers::shader_pipeline::resolve_shader_source(spec) {
                self.ipc_emit_event(sauce_compositor_ipc::Event::CompositorError {
                    message: format!("shader slot '{slot}' error: {err}"),
                    code: String::from("SHADER_COMPILE_ERROR"),
                });
                return Err(err);
            }
        }
        if patch.ephemeral {
            self.niri.preview_state = Some(next.clone());
        } else {
            self.niri.committed_state = next.clone();
            self.niri.preview_state = None;
        }
        let _ = self.niri.shader_pipeline.sync_from_map(&next.shaders.slots);
        self.reload_config(Ok(config));
        self.ipc_emit_event(sauce_compositor_ipc::Event::StateChanged {
            ephemeral: patch.ephemeral,
        });
        Ok(())
    }

    pub fn apply_full_state(
        &mut self,
        new_state: sauce_compositor_ipc::CompositorState,
    ) -> Result<(), String> {
        let config = Config::from_compositor_state(&new_state).map_err(|e| e.0)?;
        for (&slot, spec) in &new_state.shaders.slots {
            if slot == sauce_compositor_ipc::ShaderSlot::Backdrop
                && spec.source.is_none()
                && spec.path.is_none()
            {
                spec.validate()?;
                continue;
            }
            if let Err(err) = crate::render_helpers::shader_pipeline::resolve_shader_source(spec) {
                self.ipc_emit_event(sauce_compositor_ipc::Event::CompositorError {
                    message: format!("shader slot '{slot}' error: {err}"),
                    code: String::from("SHADER_COMPILE_ERROR"),
                });
                return Err(err);
            }
        }
        let _ = self
            .niri
            .shader_pipeline
            .sync_from_map(&new_state.shaders.slots);
        self.niri.committed_state = new_state;
        self.niri.preview_state = None;
        self.reload_config(Ok(config));
        self.ipc_emit_event(sauce_compositor_ipc::Event::StateChanged { ephemeral: false });
        Ok(())
    }

    pub fn revert_ephemeral_state(&mut self) -> Result<(), String> {
        if self.niri.preview_state.take().is_some() {
            let config =
                Config::from_compositor_state(&self.niri.committed_state).map_err(|e| e.0)?;
            let _ = self
                .niri
                .shader_pipeline
                .sync_from_map(&self.niri.committed_state.shaders.slots);
            self.reload_config(Ok(config));
            self.ipc_emit_event(sauce_compositor_ipc::Event::StateChanged { ephemeral: false });
        }
        Ok(())
    }

    pub fn save_committed_state(&self) -> Result<String, String> {
        sauce_compositor_config::save_state_atomic(
            &self.niri.state_path,
            &self.niri.committed_state,
        )
        .map_err(|e| e.0)?;
        Ok(self.niri.state_path.display().to_string())
    }

    pub fn add_bind(&mut self, spec: sauce_compositor_ipc::BindSpec) -> Result<(), String> {
        spec.validate()?;
        let mut next = self.niri.committed_state.clone();
        next.keybinds.retain(|b| b.key != spec.key);
        next.keybinds.push(spec);
        self.apply_full_state(next)
    }

    pub fn remove_bind(&mut self, key: &str) -> Result<(), String> {
        let mut next = self.niri.committed_state.clone();
        let before = next.keybinds.len();
        next.keybinds.retain(|b| b.key != key);
        if next.keybinds.len() == before {
            return Err(format!("bind '{key}' not found"));
        }
        self.apply_full_state(next)
    }

    pub fn add_window_rule(
        &mut self,
        rule: sauce_compositor_ipc::WindowRule,
    ) -> Result<(), String> {
        rule.validate()?;
        let mut next = self.niri.committed_state.clone();
        next.window_rules.push(rule);
        self.apply_full_state(next)
    }

    pub fn add_layer_rule(
        &mut self,
        rule: sauce_compositor_ipc::LayerRule,
    ) -> Result<(), String> {
        rule.validate()?;
        let mut next = self.niri.committed_state.clone();
        next.layer_rules.push(rule);
        self.apply_full_state(next)
    }

    pub fn set_window_sticky(&mut self, id: Option<u64>, sticky: Option<bool>) {
        let target_id = id.or_else(|| self.niri.layout.focus().map(|w| w.id().get()));
        let Some(target_id) = target_id else {
            return;
        };
        let mut changed = false;
        for ws in self.niri.layout.workspaces_mut() {
            if let Some(mapped) = ws.windows_mut().find(|w| w.id().get() == target_id) {
                let next = sticky.unwrap_or(!mapped.is_sticky());
                mapped.set_sticky(next);
                changed = true;
                break;
            }
        }
        if changed {
            self.niri.queue_redraw_all();
            self.ipc_refresh_windows();
        }
    }

    pub fn toggle_window_above_fullscreen(&mut self, id: Option<u64>) {
        let target_id = id.or_else(|| self.niri.layout.focus().map(|w| w.id().get()));
        let Some(target_id) = target_id else {
            return;
        };
        let mut changed = false;
        for ws in self.niri.layout.workspaces_mut() {
            if let Some(mapped) = ws.windows_mut().find(|w| w.id().get() == target_id) {
                let next = !mapped.above_fullscreen();
                mapped.set_above_fullscreen(next);
                changed = true;
                break;
            }
        }
        if changed {
            self.niri.queue_redraw_all();
            self.ipc_refresh_windows();
        }
    }

    pub fn set_workspace_layout(
        &mut self,
        mode: sauce_compositor_ipc::WorkspaceLayoutMode,
        reference: Option<sauce_compositor_config::WorkspaceReference>,
    ) {
        let ws_id = if let Some(ref r) = reference {
            match r {
                sauce_compositor_config::WorkspaceReference::Id(id) => Some(*id),
                sauce_compositor_config::WorkspaceReference::Index(idx) => self
                    .niri
                    .layout
                    .workspaces()
                    .nth(usize::from(idx.saturating_sub(1)))
                    .map(|(_, _, ws)| ws.id().get()),
                sauce_compositor_config::WorkspaceReference::Name(name) => self
                    .niri
                    .layout
                    .workspaces()
                    .find(|(_, _, ws)| ws.name().is_some_and(|n| n.eq_ignore_ascii_case(name)))
                    .map(|(_, _, ws)| ws.id().get()),
            }
        } else {
            self.niri
                .layout
                .active_workspace()
                .map(|ws| ws.id().get())
        };

        let Some(ws_id) = ws_id else {
            return;
        };

        for ws in self.niri.layout.workspaces_mut() {
            if ws.id().get() == ws_id {
                ws.set_layout_mode(mode);
                ws.apply_hybrid_layout(|w| w.id().get());
                break;
            }
        }

        self.niri.queue_redraw_all();
        self.ipc_emit_event(sauce_compositor_ipc::Event::WorkspaceLayoutChanged {
            workspace_id: ws_id,
            layout_mode: mode,
        });
        self.ipc_refresh_workspaces();
    }

    pub fn cycle_workspace_layout(
        &mut self,
        reference: Option<sauce_compositor_config::WorkspaceReference>,
    ) {
        let current = self
            .niri
            .layout
            .active_workspace()
            .map(|ws| ws.layout_mode())
            .unwrap_or_default();
        self.set_workspace_layout(current.next(), reference);
    }

    pub fn toggle_scratchpad(&mut self, name: String) {
        let info = self.niri.scratchpads.toggle(&name);
        if info.visible && info.window_id.is_none() {
            if let Some(slot) = self.niri.scratchpads.slots.get(&name) {
                if let Some(cmd) = &slot.config.command {
                    let (token, _) = self.niri.activation_state.create_external_token(None);
                    crate::utils::spawning::spawn(cmd.clone(), Some(token.clone()));
                }
            }
        }
        self.ipc_emit_event(sauce_compositor_ipc::Event::ScratchpadToggled {
            name: info.name,
            visible: info.visible,
            window_id: info.window_id,
        });
        self.niri.queue_redraw_all();
    }

    pub fn move_window_to_scratchpad(&mut self, id: Option<u64>, name: String) {
        let target_id = id.or_else(|| self.niri.layout.focus().map(|w| w.id().get()));
        let Some(target_id) = target_id else {
            return;
        };
        let info = self.niri.scratchpads.bind_window(&name, target_id);
        self.ipc_emit_event(sauce_compositor_ipc::Event::ScratchpadToggled {
            name: info.name,
            visible: info.visible,
            window_id: info.window_id,
        });
        self.niri.queue_redraw_all();
    }

    pub fn list_scratchpads(&self) -> Vec<sauce_compositor_ipc::ScratchpadInfo> {
        self.niri.scratchpads.list()
    }

    pub fn minimize_window(
        &mut self,
        id: Option<u64>,
        target_rect: Option<sauce_compositor_ipc::Rect>,
    ) {
        let target_id = id.or_else(|| self.niri.layout.focus().map(|w| w.id().get()));
        let Some(target_id) = target_id else {
            return;
        };
        let mut found = None;
        for ws in self.niri.layout.workspaces_mut() {
            let ws_id = ws.id().get();
            if let Some(mapped) = ws.windows_mut().find(|w| w.id().get() == target_id) {
                mapped.set_minimized(true);
                found = Some((mapped.is_floating(), Some(ws_id)));
                break;
            }
        }
        if let Some((was_floating, source_workspace_id)) = found {
            self.niri.minimized_windows.insert(
                target_id,
                crate::layout::hybrid::MinimizedWindowEntry {
                    window_id: target_id,
                    target_rect,
                    was_floating,
                    source_workspace_id,
                },
            );
            let window_ids: Vec<u64> = self.niri.minimized_windows.keys().copied().collect();
            self.ipc_emit_event(sauce_compositor_ipc::Event::MinimizedWindowsChanged { window_ids });
            self.ipc_refresh_windows();
            self.niri.queue_redraw_all();
        }
    }

    pub fn unminimize_window(
        &mut self,
        id: u64,
        _origin_rect: Option<sauce_compositor_ipc::Rect>,
    ) {
        if self.niri.minimized_windows.remove(&id).is_some() {
            for ws in self.niri.layout.workspaces_mut() {
                if let Some(mapped) = ws.windows_mut().find(|w| w.id().get() == id) {
                    mapped.set_minimized(false);
                    break;
                }
            }
            let window_ids: Vec<u64> = self.niri.minimized_windows.keys().copied().collect();
            self.ipc_emit_event(sauce_compositor_ipc::Event::MinimizedWindowsChanged { window_ids });
            self.ipc_refresh_windows();
            self.niri.queue_redraw_all();
        }
    }

    pub fn set_dwt(&mut self, enabled: bool) {
        self.niri.dwt_override = Some(enabled);
        for device in self.niri.devices.iter().cloned() {
            if device.config_tap_finger_count() > 0 {
                let _ = device.config_dwt_set_enabled(enabled);
            }
        }
        self.ipc_emit_event(sauce_compositor_ipc::Event::DwtToggled { enabled });
    }

    pub fn toggle_dwt(&mut self) {
        let current = self
            .niri
            .dwt_override
            .unwrap_or_else(|| self.niri.config.borrow().input.touchpad.dwt);
        self.set_dwt(!current);
    }

    pub fn set_gaming_mode(&mut self, manual: Option<bool>) {
        self.niri.gaming_mode.manual_override = manual;
        self.refresh_gaming_mode();
    }

    pub fn refresh_gaming_mode(&mut self) {
        let active_fs = self
            .niri
            .layout
            .focus()
            .filter(|m| m.sizing_mode().is_fullscreen())
            .map(|m| m.id().get());
        let cfg = self.niri.config.borrow().gaming_mode.clone();
        if let Some((active, window_id)) = self.niri.gaming_mode.recompute(&cfg, active_fs) {
            // Wire `gaming_mode.bypass_blur` directly into the live render pass config.
            self.niri.config.borrow_mut().blur.off = self.niri.gaming_mode.should_bypass_blur(&cfg);
            self.ipc_emit_event(sauce_compositor_ipc::Event::GamingModeChanged {
                active,
                window_id,
            });
            self.niri.queue_redraw_all();
        }
    }

    pub fn set_shader_slot(
        &mut self,
        slot: sauce_compositor_ipc::ShaderSlot,
        spec: sauce_compositor_ipc::ShaderProgramSpec,
    ) -> Result<(), String> {
        let enabled = spec.enabled;
        match self.niri.shader_pipeline.set_slot(slot, spec.clone()) {
            Ok(revision) => {
                let mut next_state = self.niri.committed_state.clone();
                next_state.shaders.slots.insert(slot, spec);
                let config = Config::from_compositor_state(&next_state).map_err(|e| e.0)?;
                self.niri.committed_state = next_state;
                // Reload config so `shaders::sync_custom_effect_programs(renderer, &config)`
                // compiles the GLSL program directly on the live GlesRenderer!
                self.reload_config(Ok(config));
                self.ipc_emit_event(sauce_compositor_ipc::Event::ShaderUpdated {
                    slot,
                    enabled,
                    revision,
                });
                Ok(())
            }
            Err(err) => {
                self.ipc_emit_event(sauce_compositor_ipc::Event::CompositorError {
                    message: format!("shader slot '{slot}' failed: {err}"),
                    code: String::from("SHADER_COMPILE_ERROR"),
                });
                Err(err)
            }
        }
    }

    pub fn clear_shader_slot(&mut self, slot: sauce_compositor_ipc::ShaderSlot) {
        let revision = self.niri.shader_pipeline.clear_slot(slot);
        self.niri.committed_state.shaders.slots.remove(&slot);
        if let Ok(config) = Config::from_compositor_state(&self.niri.committed_state) {
            self.reload_config(Ok(config));
        }
        self.ipc_emit_event(sauce_compositor_ipc::Event::ShaderUpdated {
            slot,
            enabled: false,
            revision,
        });
    }

    pub fn list_shaders(&self) -> Vec<sauce_compositor_ipc::ShaderSlotInfo> {
        self.niri.shader_pipeline.list_slots()
    }

    pub fn register_luminance_probe(
        &mut self,
        id: String,
        rect: sauce_compositor_ipc::Rect,
    ) -> Result<(), String> {
        self.niri.luminance_probes.register(id, rect)
    }

    pub fn unregister_luminance_probe(&mut self, id: &str) -> Result<(), String> {
        if self.niri.luminance_probes.unregister(id) {
            Ok(())
        } else {
            Err(format!("luminance probe '{id}' not found"))
        }
    }

    pub fn record_luminance_sample(&mut self, id: &str, luminance: f32) {
        if let Some((lum, is_light)) = self.niri.luminance_probes.sample(id, luminance) {
            self.ipc_emit_event(sauce_compositor_ipc::Event::BackdropLuminanceChanged {
                id: id.to_owned(),
                luminance: lum,
                is_light,
            });
        }
    }

    pub fn reload_config(&mut self, config: Result<Config, ()>) {
        let _span = tracy_client::span!("State::reload_config");

        let mut config = match config {
            Ok(config) => config,
            Err(()) => {
                self.ipc_emit_event(sauce_compositor_ipc::Event::CompositorError {
                    message: String::from("Failed to parse configuration"),
                    code: String::from("CONFIG_PARSE_ERROR"),
                });
                self.niri.queue_redraw_all();

                #[cfg(feature = "dbus")]
                self.niri.a11y_announce_config_error();

                return;
            }
        };

        // Sync scratchpad definitions, runtime DWT override, and gaming mode blur bypass.
        self.niri.scratchpads.sync_configs(&config.scratchpads);
        if let Some(dwt) = self.niri.dwt_override {
            config.input.touchpad.dwt = dwt;
        }
        if self.niri.gaming_mode.should_bypass_blur(&config.gaming_mode) {
            config.blur.off = true;
        }

        // Find & orphan removed named workspaces.
        let mut removed_workspaces: Vec<String> = vec![];
        for ws in &self.niri.config.borrow().workspaces {
            if !config.workspaces.iter().any(|w| w.name == ws.name) {
                removed_workspaces.push(ws.name.0.clone());
            }
        }
        for name in removed_workspaces {
            self.niri.layout.unname_workspace(&name);
        }

        self.niri.layout.update_config(&config);
        for mapped in self.niri.mapped_layer_surfaces.values_mut() {
            mapped.update_config(&config);
        }

        // Create new named workspaces.
        for ws_config in &config.workspaces {
            self.niri.layout.ensure_named_workspace(ws_config);
        }

        let rate = 1.0 / config.animations.slowdown.max(0.001);
        self.niri.clock.set_rate(rate);
        self.niri
            .clock
            .set_complete_instantly(config.animations.off);

        *CHILD_ENV.write().unwrap() = mem::take(&mut config.environment);

        let mut reload_xkb = false;
        let mut libinput_config_changed = false;
        let mut output_config_changed = false;
        let mut preserved_output_config = None;
        let mut window_rules_changed = false;
        let mut layer_rules_changed = false;
        let mut shaders_changed = false;
        let mut cursor_inactivity_timeout_changed = false;
        let mut _recent_windows_changed = false;
        let mut xwls_changed = false;
        let mut old_config = self.niri.config.borrow_mut();

        // Reload the cursor.
        if config.cursor != old_config.cursor {
            self.niri
                .cursor_manager
                .reload(&config.cursor.xcursor_theme, config.cursor.xcursor_size);
            self.niri.cursor_texture_cache.clear();
        }

        if config.debug.nested_show_host_cursor != old_config.debug.nested_show_host_cursor {
            self.backend
                .set_host_cursor_visible(config.debug.nested_show_host_cursor);
        }

        // We need &mut self to reload the xkb config, so just store it here.
        if config.input.keyboard.xkb != old_config.input.keyboard.xkb {
            reload_xkb = true;
        }

        // Reload the repeat info.
        if config.input.keyboard.repeat_rate != old_config.input.keyboard.repeat_rate
            || config.input.keyboard.repeat_delay != old_config.input.keyboard.repeat_delay
        {
            let keyboard = self.niri.seat.get_keyboard().unwrap();
            keyboard.change_repeat_info(
                config.input.keyboard.repeat_rate.into(),
                config.input.keyboard.repeat_delay.into(),
            );
        }

        if config.input.touchpad != old_config.input.touchpad
            || config.input.mouse != old_config.input.mouse
            || config.input.trackball != old_config.input.trackball
            || config.input.trackpoint != old_config.input.trackpoint
            || config.input.tablet != old_config.input.tablet
            || config.input.touch != old_config.input.touch
        {
            libinput_config_changed = true;
        }

        let ignored_nodes_changed =
            config.debug.ignored_drm_devices != old_config.debug.ignored_drm_devices;

        if config.outputs != self.niri.config_file_output_config {
            output_config_changed = true;
            self.niri
                .config_file_output_config
                .clone_from(&config.outputs);
        } else {
            // Output config did not change from the last disk load, so we need to preserve the
            // transient changes.
            preserved_output_config = Some(mem::take(&mut old_config.outputs));
        }

        let binds_changed = config.binds != old_config.binds;
        let new_mod_key = self.backend.mod_key(&config);
        if new_mod_key != self.backend.mod_key(&old_config) || binds_changed {
            self.niri.mods_with_mouse_binds = mods_with_mouse_binds(new_mod_key, &config.binds);
            self.niri.mods_with_horizontal_wheel_binds =
                mods_with_horizontal_wheel_binds(new_mod_key, &config.binds);
            self.niri.mods_with_vertical_wheel_binds =
                mods_with_vertical_wheel_binds(new_mod_key, &config.binds);
            self.niri.mods_with_tablet_stylus_binds =
                mods_with_tablet_stylus_binds(new_mod_key, &config.binds);
            self.niri.mods_with_finger_scroll_binds =
                mods_with_finger_scroll_binds(new_mod_key, &config.binds);
        }

        if config.window_rules != old_config.window_rules {
            window_rules_changed = true;
        }

        if config.layer_rules != old_config.layer_rules {
            layer_rules_changed = true;
        }

        if window_rules_changed
            || layer_rules_changed
            || config.blur_kernel != old_config.blur_kernel
        {
            self.backend.with_primary_renderer(|renderer| {
                shaders::sync_custom_effect_programs(renderer, &config);
            });
            shaders_changed = true;
        }

        if config.animations.window_resize.custom_shader
            != old_config.animations.window_resize.custom_shader
        {
            let src = config.animations.window_resize.custom_shader.as_deref();
            self.backend.with_primary_renderer(|renderer| {
                shaders::set_custom_resize_program(renderer, src);
            });
            shaders_changed = true;
        }

        if config.animations.window_close.custom_shader
            != old_config.animations.window_close.custom_shader
        {
            let src = config.animations.window_close.custom_shader.as_deref();
            self.backend.with_primary_renderer(|renderer| {
                shaders::set_custom_close_program(renderer, src);
            });
            shaders_changed = true;
        }

        if config.animations.window_open.custom_shader
            != old_config.animations.window_open.custom_shader
        {
            let src = config.animations.window_open.custom_shader.as_deref();
            self.backend.with_primary_renderer(|renderer| {
                shaders::set_custom_open_program(renderer, src);
            });
            shaders_changed = true;
        }

        if config.animations.popup_close.custom_shader
            != old_config.animations.popup_close.custom_shader
        {
            let src = config.animations.popup_close.custom_shader.as_deref();
            self.backend.with_primary_renderer(|renderer| {
                shaders::set_custom_popup_close_program(renderer, src);
            });
            shaders_changed = true;
        }

        if config.animations.popup_open.custom_shader
            != old_config.animations.popup_open.custom_shader
        {
            let src = config.animations.popup_open.custom_shader.as_deref();
            self.backend.with_primary_renderer(|renderer| {
                shaders::set_custom_popup_open_program(renderer, src);
            });
            shaders_changed = true;
        }

        if config.animations.layer_close.custom_shader
            != old_config.animations.layer_close.custom_shader
        {
            let src = config.animations.layer_close.custom_shader.as_deref();
            self.backend.with_primary_renderer(|renderer| {
                shaders::set_custom_layer_close_program(renderer, src);
            });
            shaders_changed = true;
        }

        if config.animations.layer_open.custom_shader
            != old_config.animations.layer_open.custom_shader
        {
            let src = config.animations.layer_open.custom_shader.as_deref();
            self.backend.with_primary_renderer(|renderer| {
                shaders::set_custom_layer_open_program(renderer, src);
            });
            shaders_changed = true;
        }

        if config.cursor.hide_after_inactive_ms != old_config.cursor.hide_after_inactive_ms {
            cursor_inactivity_timeout_changed = true;
        }

        if config.debug.keep_laptop_panel_on_when_lid_is_closed
            != old_config.debug.keep_laptop_panel_on_when_lid_is_closed
        {
            output_config_changed = true;
        }

        if config.debug.ignored_drm_devices != old_config.debug.ignored_drm_devices {
            output_config_changed = true;
        }

        // FIXME: move backdrop rendering into layout::Monitor, then this will become unnecessary.
        if config.overview.backdrop_color != old_config.overview.backdrop_color {
            output_config_changed = true;
        }
        if config.layout.background_color != old_config.layout.background_color {
            output_config_changed = true;
        }

        if config.recent_windows != old_config.recent_windows {
            _recent_windows_changed = true;
        }

        if config.xwayland_satellite != old_config.xwayland_satellite {
            xwls_changed = true;
        }

        *old_config = config;

        if let Some(outputs) = preserved_output_config {
            old_config.outputs = outputs;
        }

        // Release the borrow.
        drop(old_config);

        // Now with a &mut self we can reload the xkb config.
        if reload_xkb {
            self.load_configured_keymap();
        }

        if libinput_config_changed {
            let config = self.niri.config.borrow();
            for mut device in self.niri.devices.iter().cloned() {
                apply_libinput_settings(
                    &config.input,
                    &mut device,
                    self.niri.touchpad_disabled_by_toggle,
                );
            }
        }

        if ignored_nodes_changed {
            self.backend.update_ignored_nodes_config(&mut self.niri);
        }

        if output_config_changed {
            self.reload_output_config();
        }

        if window_rules_changed {
            self.niri.recompute_window_rules();
        }

        if layer_rules_changed {
            self.niri.recompute_layer_rules();
        }

        if shaders_changed {
            self.niri.update_shaders();
        }

        if cursor_inactivity_timeout_changed {
            // Force reset due to timeout change.
            self.niri.pointer_inactivity_timer_got_reset = false;
            self.niri.reset_pointer_inactivity_timer();
        }

        if xwls_changed {
            // If xwl-s was previously working and is now off, we don't try to kill it or stop
            // watching the sockets, for simplicity's sake.
            let was_working = self.niri.satellite.is_some();

            // Try to start, or restart in case the user corrected the path or something.
            xwayland::satellite::setup(self);

            let config = self.niri.config.borrow();
            let display_name = (!config.xwayland_satellite.off)
                .then_some(self.niri.satellite.as_ref())
                .flatten()
                .map(|satellite| satellite.display_name().to_owned());

            if let Some(name) = &display_name {
                if !was_working {
                    info!("listening on X11 socket: {name}");
                }
            }

            // This won't change the systemd environment, but oh well.
            *CHILD_DISPLAY.write().unwrap() = display_name;
        }

        // Can't really update xdg-decoration settings since we have to hide the globals for CSD
        // due to the SDL2 bug... I don't imagine clients are prepared for the xdg-decoration
        // global suddenly appearing? Either way, right now it's live-reloaded in a sense that new
        // clients will use the new xdg-decoration setting.

        self.niri.queue_redraw_all();
    }

    pub fn reload_output_config(&mut self) {
        let mut resized_outputs = vec![];
        let mut recolored_outputs = vec![];

        for output in self.niri.global_space.outputs() {
            let name = output.user_data().get::<OutputName>().unwrap();
            let full_config = self.niri.config.borrow_mut();
            let config = full_config.outputs.find(name);

            let scale = config
                .and_then(|c| c.scale)
                .map(|s| s.0)
                .or_else(|| winit_scale(output))
                .unwrap_or_else(|| {
                    let size_mm = output.physical_properties().size;
                    let resolution = output.current_mode().unwrap().size;
                    guess_monitor_scale(size_mm, resolution)
                });
            let scale = closest_representable_scale(scale.clamp(0.1, 10.));

            let mut transform = panel_orientation(output)
                + config
                    .map(|c| ipc_transform_to_smithay(c.transform))
                    .unwrap_or(Transform::Normal);
            // FIXME: fix winit damage on other transforms.
            if name.connector == "winit" {
                transform = Transform::Flipped180;
            }

            if output.current_scale().fractional_scale() != scale
                || output.current_transform() != transform
            {
                output.change_current_state(
                    None,
                    Some(transform),
                    Some(output::Scale::Fractional(scale)),
                    None,
                );
                self.niri.ipc_outputs_changed = true;
                resized_outputs.push(output.clone());
            }

            let mut backdrop_color = config
                .and_then(|c| c.backdrop_color)
                .unwrap_or(full_config.overview.backdrop_color)
                .to_array_unpremul();
            backdrop_color[3] = 1.;
            let backdrop_color = Color32F::from(backdrop_color);

            if let Some(state) = self.niri.output_state.get_mut(output) {
                if state.backdrop_buffer.color() != backdrop_color {
                    state.backdrop_buffer.set_color(backdrop_color);
                    recolored_outputs.push(output.clone());
                }
            }

            for mon in self.niri.layout.monitors_mut() {
                if mon.output() != output {
                    continue;
                }

                let mut layout_config = config.and_then(|c| c.layout.clone());
                // Support the deprecated non-layout background-color key.
                if let Some(layout) = &mut layout_config {
                    if layout.background_color.is_none() {
                        layout.background_color = config.and_then(|c| c.background_color);
                    }
                }

                if mon.update_layout_config(layout_config) {
                    // Also redraw these; if anything, the background color could've changed.
                    recolored_outputs.push(output.clone());
                }
                break;
            }
        }

        for output in resized_outputs {
            self.niri.output_resized(&output);
        }

        for output in recolored_outputs {
            self.niri.queue_redraw(&output);
        }

        self.backend.on_output_config_changed(&mut self.niri);

        self.niri.reposition_outputs(None);

        if let Some(touch) = self.niri.seat.get_touch() {
            touch.cancel(self);
        }

        let config = self.niri.config.borrow().outputs.clone();
        self.niri.output_management_state.on_config_changed(config);
    }

    pub fn modify_output_config<F>(&mut self, name: &str, fun: F)
    where
        F: FnOnce(&mut sauce_compositor_config::Output),
    {
        // Try hard to find the output config section corresponding to the output set by the
        // user. Since if we add a new section and some existing section also matches the
        // output, then our new section won't do anything.
        let temp;
        let match_name = if let Some(output) = self.niri.output_by_name_match(name) {
            output.user_data().get::<OutputName>().unwrap()
        } else if let Some(output_name) = self
            .backend
            .tty_checked()
            .and_then(|tty| tty.disconnected_connector_name_by_name_match(name))
        {
            temp = output_name;
            &temp
        } else {
            // Even if name is "make model serial", matching will work fine this way.
            temp = OutputName {
                connector: name.to_owned(),
                make: None,
                model: None,
                serial: None,
            };
            &temp
        };

        let mut config = self.niri.config.borrow_mut();
        let config = if let Some(config) = config.outputs.find_mut(match_name) {
            config
        } else {
            config.outputs.0.push(sauce_compositor_config::Output {
                // Save name as set by the user.
                name: String::from(name),
                ..Default::default()
            });
            config.outputs.0.last_mut().unwrap()
        };

        fun(config);
    }

    pub fn apply_transient_output_config(&mut self, name: &str, action: sauce_compositor_ipc::OutputAction) {
        self.modify_output_config(name, move |config| match action {
            sauce_compositor_ipc::OutputAction::Off => config.off = true,
            sauce_compositor_ipc::OutputAction::On => config.off = false,
            sauce_compositor_ipc::OutputAction::Mode { mode } => {
                config.mode = match mode {
                    sauce_compositor_ipc::ModeToSet::Automatic => None,
                    sauce_compositor_ipc::ModeToSet::Specific(mode) => Some(sauce_compositor_config::output::Mode {
                        custom: false,
                        mode,
                    }),
                };
                config.modeline = None;
            }
            sauce_compositor_ipc::OutputAction::CustomMode { mode } => {
                config.mode = Some(sauce_compositor_config::output::Mode { custom: true, mode });
                config.modeline = None;
            }
            sauce_compositor_ipc::OutputAction::Modeline {
                clock,
                hdisplay,
                hsync_start,
                hsync_end,
                htotal,
                vdisplay,
                vsync_start,
                vsync_end,
                vtotal,
                hsync_polarity,
                vsync_polarity,
            } => {
                // Do not reset config.mode to None since it's used as a fallback.
                config.modeline = Some(sauce_compositor_config::output::Modeline {
                    clock,
                    hdisplay,
                    hsync_start,
                    hsync_end,
                    htotal,
                    vdisplay,
                    vsync_start,
                    vsync_end,
                    vtotal,
                    hsync_polarity,
                    vsync_polarity,
                })
            }
            sauce_compositor_ipc::OutputAction::Scale { scale } => {
                config.scale = match scale {
                    sauce_compositor_ipc::ScaleToSet::Automatic => None,
                    sauce_compositor_ipc::ScaleToSet::Specific(scale) => Some(FloatOrInt(scale)),
                }
            }
            sauce_compositor_ipc::OutputAction::Transform { transform } => config.transform = transform,
            sauce_compositor_ipc::OutputAction::Position { position } => {
                config.position = match position {
                    sauce_compositor_ipc::PositionToSet::Automatic => None,
                    sauce_compositor_ipc::PositionToSet::Specific(position) => Some(sauce_compositor_config::Position {
                        x: position.x,
                        y: position.y,
                    }),
                }
            }
            sauce_compositor_ipc::OutputAction::Vrr { vrr } => {
                config.variable_refresh_rate = if vrr.vrr {
                    Some(sauce_compositor_config::Vrr {
                        on_demand: vrr.on_demand,
                    })
                } else {
                    None
                }
            }
            sauce_compositor_ipc::OutputAction::MaxBpc { max_bpc } => config.max_bpc = Some(MaxBpc(max_bpc)),
        });

        self.reload_output_config();
    }

    pub fn refresh_ipc_outputs(&mut self) {
        if !self.niri.ipc_outputs_changed {
            return;
        }
        self.niri.ipc_outputs_changed = false;

        let _span = tracy_client::span!("State::refresh_ipc_outputs");

        for ipc_output in self.backend.ipc_outputs().lock().unwrap().values_mut() {
            let logical = self
                .niri
                .global_space
                .outputs()
                .find(|output| output.name() == ipc_output.name)
                .map(logical_output);
            ipc_output.logical = logical;
        }

        #[cfg(feature = "dbus")]
        self.niri.on_ipc_outputs_changed();

        let new_config = self.backend.ipc_outputs().lock().unwrap().clone();
        self.niri.output_management_state.notify_changes(new_config);
    }

    pub fn open_screenshot_ui(&mut self, show_pointer: bool, _path: Option<String>) {
        if self.niri.is_locked() {
            return;
        }
        self.ipc_emit_event(sauce_compositor_ipc::Event::ScreenshotRequested { show_pointer });
    }

    /// Cancel pointing device grabs like drag-and-drop, etc.
    pub fn cancel_pointing_grabs(&mut self) {
        let time = InputTime::now();
        self.niri
            .seat
            .get_pointer()
            .unwrap()
            .unset_grab(self, SERIAL_COUNTER.next_serial(), time);
        if let Some(touch) = self.niri.seat.get_touch() {
            touch.unset_grab(self);
        }

        for tool in self.niri.seat.tablet_seat().get_tools().into_values() {
            tool.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
        }
    }

    pub fn handle_pick_color(&mut self, tx: async_channel::Sender<Option<sauce_compositor_ipc::PickedColor>>) {
        let pointer = self.niri.seat.get_pointer().unwrap();
        let start_data = PointerGrabStartData {
            focus: None,
            button: 0,
            location: pointer.current_location(),
        };
        let grab = PickColorGrab::new(start_data);
        pointer.set_grab(self, grab, SERIAL_COUNTER.next_serial(), Focus::Clear);
        self.niri.pick_color = Some(tx);
        self.niri
            .cursor_manager
            .set_cursor_image(CursorImageStatus::Named(CursorIcon::Crosshair));
        self.niri.queue_redraw_all();
    }

    pub fn store_unmap_snapshot(&mut self, window: &Window, output: Option<&Output>) {
        // The unmapping tile may have an xray background, in which case we will render xray
        // elements, so they need to be updated.
        self.niri.update_xray_render_elements(output);

        self.backend.with_primary_renderer(|renderer| {
            if let Some(output) = output {
                let mut ctx = RenderCtx {
                    target: RenderTarget::Output,
                    renderer,
                    xray: None,
                };

                self.niri.fill_xray_elements(ctx.r(), output);

                // If any background layer has block_out_from, also fill the Screencast xray
                // buffer so the unmap snapshot can render a buffer with blocked-out background.
                //
                // This will be used in Tile::render_snapshot().
                let has_blocked_out = self.niri.has_blocked_out_background_layers(output);
                if has_blocked_out {
                    let screencast_ctx = RenderCtx {
                        target: RenderTarget::Screencast,
                        ..ctx.r()
                    };
                    self.niri.fill_xray_elements(screencast_ctx, output);
                }

                let state = self.niri.output_state.get_mut(output).unwrap();
                self.niri.layout.store_unmap_snapshot(
                    renderer,
                    Some(&mut state.xray),
                    has_blocked_out,
                    window,
                );

                self.niri.clear_xray_elements(output);
            } else {
                self.niri
                    .layout
                    .store_unmap_snapshot(renderer, None, false, window);
            }
        });
    }

    #[cfg(not(feature = "xdp-gnome-screencast"))]
    pub fn set_dynamic_cast_target(&mut self, _target: CastTarget) {}

    #[cfg(feature = "dbus")]
    pub fn on_screen_shot_msg(
        &mut self,
        to_screenshot: &async_channel::Sender<NiriToScreenshot>,
        msg: ScreenshotToNiri,
    ) {
        match msg {
            ScreenshotToNiri::TakeScreenshot { include_cursor } => {
                self.handle_take_screenshot(to_screenshot, include_cursor);
            }
            ScreenshotToNiri::PickColor(tx) => {
                self.handle_pick_color(tx);
            }
        }
    }

    #[cfg(feature = "dbus")]
    fn handle_take_screenshot(
        &mut self,
        to_screenshot: &async_channel::Sender<NiriToScreenshot>,
        include_cursor: bool,
    ) {
        let _span = tracy_client::span!("TakeScreenshot");

        let rv = self.backend.with_primary_renderer(|renderer| {
            let on_done = {
                let to_screenshot = to_screenshot.clone();
                move |path| {
                    let msg = NiriToScreenshot::ScreenshotResult(Some(path));
                    if let Err(err) = to_screenshot.send_blocking(msg) {
                        warn!("error sending path to screenshot: {err:?}");
                    }
                }
            };

            let res = self
                .niri
                .screenshot_all_outputs(renderer, include_cursor, on_done);

            if let Err(err) = res {
                warn!("error taking a screenshot: {err:?}");

                let msg = NiriToScreenshot::ScreenshotResult(None);
                if let Err(err) = to_screenshot.send_blocking(msg) {
                    warn!("error sending None to screenshot: {err:?}");
                }
            }
        });

        if rv.is_none() {
            let msg = NiriToScreenshot::ScreenshotResult(None);
            if let Err(err) = to_screenshot.send_blocking(msg) {
                warn!("error sending None to screenshot: {err:?}");
            }
        }
    }

    #[cfg(feature = "dbus")]
    pub fn on_gnome_shell_msg(&mut self, msg: ShellToNiri) {
        match msg {
            ShellToNiri::GrabAccelerators {
                accelerators,
                results: tx,
            } => {
                trace!("GrabAccelerators: requesting grab accelerators: {accelerators:?}");
                let results = self
                    .niri
                    .global_shortcuts_portal_binds
                    .grab_accelerators(&accelerators);

                trace!("GrabAccelerators: returning actions: {results:?}");
                if let Err(err) = tx.send_blocking(results) {
                    warn!("error sending grab accelerators result to gnome shell: {err:?}");
                }
            }
            ShellToNiri::UngrabAccelerators {
                actions,
                result: tx,
            } => {
                trace!("UngrabAccelerators: requesting ungrab accelerators: {actions:?}",);
                let result = self
                    .niri
                    .global_shortcuts_portal_binds
                    .ungrab_accelerators(&actions);

                trace!("UngrabAccelerators: returning result: {result:?}");
                if let Err(err) = tx.send_blocking(result) {
                    warn!("error sending ungrab accelerators result to gnome shell: {err:?}");
                }
            }
        }
    }

    #[cfg(feature = "dbus")]
    pub fn on_introspect_msg(
        &mut self,
        to_introspect: &async_channel::Sender<NiriToIntrospect>,
        msg: IntrospectToNiri,
    ) {
        use crate::utils::with_toplevel_role;

        let IntrospectToNiri::GetWindows = msg;
        let _span = tracy_client::span!("GetWindows");

        let mut windows = HashMap::new();

        #[cfg(feature = "xdp-gnome-screencast")]
        windows.insert(
            self.niri.casting.dynamic_cast_id_for_portal.get(),
            gnome_shell_introspect::WindowProperties {
                title: String::from("niri Dynamic Cast Target"),
                app_id: String::from("rs.bxt.niri.desktop"),
            },
        );

        self.niri.layout.with_windows(|mapped, _, _, _| {
            let id = mapped.id().get();
            let props = with_toplevel_role(mapped.toplevel(), |role| {
                gnome_shell_introspect::WindowProperties {
                    title: role.title.clone().unwrap_or_default(),
                    app_id: role
                        .app_id
                        .as_ref()
                        // We don't do proper .desktop file tracking (it's quite involved), and
                        // Wayland windows can set any app id they want. However, this seems to
                        // work well enough in practice.
                        .map(|app_id| format!("{app_id}.desktop"))
                        .unwrap_or_default(),
                }
            });

            windows.insert(id, props);
        });

        let msg = NiriToIntrospect::Windows(windows);
        if let Err(err) = to_introspect.send_blocking(msg) {
            warn!("error sending windows to introspect: {err:?}");
        }
    }

    #[cfg(feature = "dbus")]
    pub fn on_login1_msg(&mut self, msg: Login1ToNiri) {
        let Login1ToNiri::LidClosedChanged(is_closed) = msg;

        trace!("login1 lid {}", if is_closed { "closed" } else { "opened" });
        self.set_lid_closed(is_closed);
    }

    #[cfg(feature = "dbus")]
    pub fn on_locale1_msg(&mut self, msg: Locale1ToNiri) {
        let Locale1ToNiri::XkbChanged(xkb) = msg;

        trace!("locale1 xkb settings changed: {xkb:?}");
        let xkb = self.niri.xkb_from_locale1.insert(xkb);

        {
            let config = self.niri.config.borrow();
            if config.input.keyboard.xkb != Xkb::default() {
                trace!("ignoring locale1 xkb change because niri config has xkb settings");
                return;
            }
        }

        let xkb = xkb.clone();
        self.set_xkb_config(xkb.to_xkb_config());
        self.ipc_keyboard_layouts_changed();
    }
}

