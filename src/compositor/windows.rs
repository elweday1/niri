use super::*;

impl Niri {
    pub fn refresh_pointer_outputs(&mut self) {
        self.outputs_overlapping_pointer.clear();

        if !self.pointer_visibility.is_visible() {
            return;
        }

        let _span = tracy_client::span!("Niri::refresh_pointer_outputs");

        // Check whether we need to draw the tablet cursor or the regular cursor.
        let pointer_pos = self
            .tablet_cursor_location
            .unwrap_or_else(|| self.seat.get_pointer().unwrap().current_location());

        match self.cursor_manager.cursor_image() {
            CursorImageStatus::Surface(ref surface) => {
                let hotspot = with_states(surface, |states| {
                    states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .unwrap()
                        .lock()
                        .unwrap()
                        .hotspot
                })
                .to_f64();

                // FIXME we basically need to pick the largest scale factor across the overlapping
                // outputs, this is how it's usually done in clients as well.
                let mut cursor_scale = 1.;
                let mut cursor_transform = Transform::Normal;
                let mut dnd_scale = 1.;
                let mut dnd_transform = Transform::Normal;
                for output in self.global_space.outputs() {
                    let output_scale = output.current_scale().fractional_scale();
                    let geo = self.global_space.output_geometry(output).unwrap().to_f64();
                    let mut overlaps = false;

                    // Compute pointer surface overlap.

                    // Rounding matching render_pointer().
                    let surface_pos = (pointer_pos - geo.loc - hotspot)
                        .to_physical_precise_round(output_scale)
                        .to_logical(output_scale)
                        + geo.loc;
                    let mut bbox = bbox_from_surface_tree(surface, (0, 0)).to_f64();
                    bbox.loc += surface_pos;

                    if let Some(mut overlap) = geo.intersection(bbox) {
                        overlaps = true;
                        overlap.loc -= surface_pos;
                        cursor_scale = f64::max(cursor_scale, output_scale);
                        // FIXME: using the largest overlapping or "primary" output transform would
                        // make more sense here.
                        cursor_transform = output.current_transform();
                        output_update(output, Some(overlap.to_i32_up()), surface);
                    } else {
                        output_update(output, None, surface);
                    }

                    // Compute DnD icon surface overlap.
                    if let Some(dnd_icon) = &self.dnd_icon {
                        let surface = &dnd_icon.surface;

                        // Rounding matching render_pointer().
                        let surface_pos = (pointer_pos - geo.loc + dnd_icon.offset.to_f64())
                            .to_physical_precise_round(output_scale)
                            .to_logical(output_scale)
                            + geo.loc;
                        let mut bbox = bbox_from_surface_tree(surface, (0, 0)).to_f64();
                        bbox.loc += surface_pos;

                        if let Some(mut overlap) = geo.intersection(bbox) {
                            overlaps = true;
                            overlap.loc -= surface_pos;
                            dnd_scale =
                                f64::max(dnd_scale, output.current_scale().fractional_scale());
                            // FIXME: using the largest overlapping or "primary" output transform
                            // would make more sense here.
                            dnd_transform = output.current_transform();
                            output_update(output, Some(overlap.to_i32_up()), surface);
                        } else {
                            output_update(output, None, surface);
                        }
                    }

                    if overlaps {
                        self.outputs_overlapping_pointer.push(output.clone());
                    }
                }

                with_states(surface, |data| {
                    send_scale_transform(
                        surface,
                        data,
                        output::Scale::Fractional(cursor_scale),
                        cursor_transform,
                    )
                });
                if let Some(dnd_icon) = &self.dnd_icon {
                    let surface = &dnd_icon.surface;
                    with_states(surface, |data| {
                        send_scale_transform(
                            surface,
                            data,
                            output::Scale::Fractional(dnd_scale),
                            dnd_transform,
                        );
                    });
                }
            }
            cursor_image => {
                let icon = if let CursorImageStatus::Named(icon) = cursor_image {
                    *icon
                } else {
                    Default::default()
                };

                let mut dnd_scale = 1.;
                let mut dnd_transform = Transform::Normal;
                for output in self.global_space.outputs() {
                    let mut overlaps = false;
                    let output_scale = output.current_scale().fractional_scale();
                    let geo = self.global_space.output_geometry(output).unwrap().to_f64();

                    // The default cursor is rendered at the right scale for each output, which
                    // means that it may have a different hotspot for each output.
                    let cursor_scale = output.current_scale().integer_scale();
                    let cursor = self
                        .cursor_manager
                        .get_cursor_with_name(icon, cursor_scale)
                        .unwrap_or_else(|| self.cursor_manager.get_default_cursor(cursor_scale));

                    // There's no cursor surface, but there might be a DnD icon.
                    if let Some(dnd_icon) = &self.dnd_icon {
                        let surface = &dnd_icon.surface;

                        // Rounding matching render_pointer().
                        let surface_pos = (pointer_pos - geo.loc + dnd_icon.offset.to_f64())
                            .to_physical_precise_round(output_scale)
                            .to_logical(output_scale)
                            + geo.loc;
                        let mut bbox = bbox_from_surface_tree(surface, (0, 0)).to_f64();
                        bbox.loc += surface_pos;

                        if let Some(mut overlap) = geo.intersection(bbox) {
                            overlaps = true;
                            overlap.loc -= surface_pos;
                            dnd_scale = f64::max(dnd_scale, output_scale);
                            // FIXME: using the largest overlapping or "primary" output transform
                            // would make more sense here.
                            dnd_transform = output.current_transform();
                            output_update(output, Some(overlap.to_i32_up()), surface);
                        } else {
                            output_update(output, None, surface);
                        }
                    }

                    // Check the cursor image itself.
                    if !overlaps {
                        // For simplicity, we always use frame 0 for this computation. Let's hope
                        // the hotspot doesn't change between frames.
                        let frame = &cursor.frames()[0];
                        let hotspot = XCursor::hotspot(frame).to_logical(cursor_scale);

                        // Rounding matching render_pointer().
                        let pos = (pointer_pos - geo.loc - hotspot.to_f64())
                            .to_physical_precise_round(output_scale)
                            .to_logical(output_scale)
                            + geo.loc;
                        let size = Size::new(f64::from(frame.width), f64::from(frame.height))
                            / f64::from(cursor_scale);
                        let bbox = Rectangle::new(pos, size);
                        overlaps = geo.intersection(bbox).is_some();
                    }

                    if overlaps {
                        self.outputs_overlapping_pointer.push(output.clone());
                    }
                }

                if let Some(dnd_icon) = &self.dnd_icon {
                    let surface = &dnd_icon.surface;

                    with_states(surface, |data| {
                        send_scale_transform(
                            surface,
                            data,
                            output::Scale::Fractional(dnd_scale),
                            dnd_transform,
                        );
                    });
                }
            }
        }
    }

    pub fn refresh_layout(&mut self) {
        let layout_is_active = match &self.keyboard_focus {
            KeyboardFocus::Layout { .. } => true,
            KeyboardFocus::LayerShell { .. } => false,

            // Draw layout as active in these cases to reduce unnecessary window animations.
            // There's no confusion because these are both fullscreen modes.
            //
            // FIXME: when going into the screenshot UI from a layer-shell focus, and then back to
            // layer-shell, the layout will briefly draw as active, despite never having focus.
            KeyboardFocus::LockScreen { .. } => true,
            KeyboardFocus::Overview => true,
        };

        self.layout.refresh(layout_is_active);
    }

    pub fn refresh_idle_inhibit(&mut self) {
        let _span = tracy_client::span!("Niri::refresh_idle_inhibit");

        self.idle_inhibiting_surfaces.retain(|s| s.is_alive());

        let is_inhibited = self.is_fdo_idle_inhibited.load(Ordering::SeqCst)
            || self.idle_inhibiting_surfaces.iter().any(|surface| {
                with_states(surface, |states| {
                    surface_primary_scanout_output(surface, states).is_some()
                })
            });
        self.idle_notifier_state.set_is_inhibited(is_inhibited);
    }

    pub fn refresh_window_states(&mut self) {
        let _span = tracy_client::span!("Niri::refresh_window_states");

        let config = self.config.borrow();
        self.layout.with_windows_mut(|mapped, _output| {
            mapped.update_tiled_state(config.prefer_no_csd);
        });
        drop(config);
    }

    pub fn refresh_window_rules(&mut self) {
        let _span = tracy_client::span!("Niri::refresh_window_rules");

        let config = self.config.borrow();
        let window_rules = &config.window_rules;

        let mut windows = vec![];
        let mut outputs = HashSet::new();
        self.layout.with_windows_mut(|mapped, output| {
            if mapped.recompute_window_rules_if_needed(window_rules, self.is_at_startup) {
                windows.push(mapped.window.clone());

                if let Some(output) = output {
                    outputs.insert(output.clone());
                }

                // Since refresh_window_rules() is called after refresh_layout(), we need to update
                // the tiled state right here, so that it's picked up by the following
                // send_pending_configure().
                mapped.update_tiled_state(config.prefer_no_csd);
            }
        });
        drop(config);

        for win in windows {
            self.layout.update_window(&win, None);
            win.toplevel()
                .expect("no X11 support")
                .send_pending_configure();
        }
        for output in outputs {
            self.queue_redraw(&output);
        }
    }

    pub fn configure_column_chrome_toplevel(
        toplevel: &ToplevelSurface,
        size: Option<Size<i32, Logical>>,
        is_active: bool,
    ) {
        toplevel.with_pending_state(|state| {
            state.bounds = None;
            if let Some(size) = size {
                state.size = Some(size);
            }
            if is_active {
                state.states.set(xdg_toplevel::State::Activated);
            } else {
                state.states.unset(xdg_toplevel::State::Activated);
            }
            state.states.unset(xdg_toplevel::State::Fullscreen);
            state.states.unset(xdg_toplevel::State::Maximized);
        });
        update_tiled_state(toplevel, true, Some(true));
    }

    pub fn column_chrome_output(&self, col_id: u64) -> Option<&Output> {
        self.layout.outputs().find(|output| {
            self.layout
                .column_chrome_render_info(output, col_id)
                .is_some()
        })
    }

    pub fn column_chrome_is_active(&self, col_id: u64) -> bool {
        self.layout.outputs().any(|output| {
            self.layout
                .column_chrome_render_info(output, col_id)
                .is_some_and(|info| info.is_active)
        })
    }

    pub fn release_column_chrome_slot_if_unused(&mut self, col_id: u64) {
        let still_used = self
            .pending_column_chrome_meta
            .values()
            .any(|m| m.col_id == col_id && m.resource.is_alive())
            || self
                .pending_column_chromes
                .values()
                .any(|p| p.col_id == col_id && p.resource.is_alive())
            || self
                .column_chromes
                .iter()
                .any(|c| c.col_id == col_id && c.resource.is_alive());
        if !still_used {
            self.layout.set_column_chrome_slot(col_id, None);
        }
    }

    pub fn refresh_column_chromes(&mut self) {
        if self.pending_column_chrome_meta.is_empty()
            && self.pending_column_chromes.is_empty()
            && self.column_chromes.is_empty()
        {
            return;
        }

        let mut removed_cols = Vec::new();
        let mut active_slots = Vec::new();

        self.pending_column_chrome_meta.retain(|surface, meta| {
            let alive = surface.is_alive() && meta.resource.is_alive();
            let has_col = self.layout.has_column(meta.col_id);
            if alive && has_col {
                active_slots.push((meta.col_id, meta.slot));
                true
            } else {
                if !has_col && meta.resource.is_alive() {
                    meta.resource.closed();
                }
                removed_cols.push(meta.col_id);
                false
            }
        });

        self.pending_column_chromes.retain(|surface, pending| {
            let alive =
                surface.is_alive() && pending.window.alive() && pending.resource.is_alive();
            let has_col = self.layout.has_column(pending.col_id);
            if alive && has_col {
                active_slots.push((pending.col_id, pending.slot));
                true
            } else {
                if !has_col && pending.resource.is_alive() {
                    pending.resource.closed();
                }
                removed_cols.push(pending.col_id);
                false
            }
        });

        self.column_chromes.retain(|chrome| {
            let alive = chrome.mapped.window.alive() && chrome.resource.is_alive();
            let has_col = self.layout.has_column(chrome.col_id);
            if alive && has_col {
                active_slots.push((chrome.col_id, chrome.slot));
                true
            } else {
                if !has_col && chrome.resource.is_alive() {
                    chrome.resource.closed();
                }
                removed_cols.push(chrome.col_id);
                false
            }
        });

        for (col_id, slot) in active_slots {
            self.layout.set_column_chrome_slot(col_id, Some(slot));
        }
        for col_id in removed_cols {
            self.release_column_chrome_slot_if_unused(col_id);
        }

        let blur_config = self.config.borrow().blur;
        let mut outputs_to_redraw = Vec::new();

        let outputs: Vec<Output> = self.layout.outputs().cloned().collect();
        for chrome in &mut self.column_chromes {
            chrome.mapped.update_config(blur_config);
            let target_size = self.layout.column_chrome_target_size(chrome.col_id);
            let mut is_active = false;
            let mut chrome_output = None;
            for output in &outputs {
                if let Some(info) = self.layout.column_chrome_render_info(output, chrome.col_id) {
                    is_active = info.is_active;
                    chrome_output = Some(output.clone());
                    break;
                }
            }

            if chrome.last_configured_size != target_size
                || chrome.last_configured_active != Some(is_active)
            {
                chrome.last_configured_size = target_size;
                chrome.last_configured_active = Some(is_active);
                Self::configure_column_chrome_toplevel(
                    chrome.mapped.toplevel(),
                    target_size,
                    is_active,
                );
                chrome.mapped.toplevel().send_configure();
                if let Some(out) = chrome_output {
                    outputs_to_redraw.push(out);
                }
            }
        }

        for out in outputs_to_redraw {
            self.queue_redraw(&out);
        }
    }


    pub fn prune_expired_launch_origins(&mut self) {
        let now = Instant::now();
        self.pending_launch_origins
            .retain(|entry| entry.expires_at > now);
    }

    pub fn register_launch_origin(
        &mut self,
        token: Option<String>,
        app_id: Option<String>,
        output: Option<String>,
        rect: Rectangle<f64, Logical>,
        ttl_ms: Option<u32>,
    ) {
        self.prune_expired_launch_origins();
        let app_id_norm = app_id.map(|id| id.to_ascii_lowercase());
        if let Some(tok) = token.as_deref() {
            self.pending_launch_origins
                .retain(|entry| entry.token.as_deref() != Some(tok));
        } else if let Some(app) = app_id_norm.as_deref() {
            self.pending_launch_origins.retain(|entry| {
                !(entry.token.is_none()
                    && entry.app_id.as_deref() == Some(app)
                    && entry.output.as_deref() == output.as_deref())
            });
        }
        let ttl = Duration::from_millis(u64::from(ttl_ms.unwrap_or(5000).clamp(50, 60_000)));
        if self.pending_launch_origins.len() >= 64 {
            self.pending_launch_origins.remove(0);
        }
        self.pending_launch_origins.push(PendingLaunchOrigin {
            token,
            app_id: app_id_norm,
            output,
            rect,
            expires_at: Instant::now() + ttl,
        });
    }

    pub fn set_app_origin(
        &mut self,
        app_id: String,
        output: Option<String>,
        rect: Rectangle<f64, Logical>,
    ) {
        self.app_origins
            .insert((app_id.to_ascii_lowercase(), output), rect);
    }

    pub fn clear_app_origin(&mut self, app_id: &str, output: Option<&str>) {
        let key = app_id.to_ascii_lowercase();
        if let Some(out) = output {
            self.app_origins.remove(&(key, Some(out.to_owned())));
        } else {
            self.app_origins.retain(|(id, _), _| id != &key);
        }
    }

    pub fn take_launch_origin_for_token(
        &mut self,
        token: &str,
    ) -> Option<(Rectangle<f64, Logical>, Option<String>)> {
        self.prune_expired_launch_origins();
        let pos = self
            .pending_launch_origins
            .iter()
            .rposition(|entry| entry.token.as_deref() == Some(token))?;
        let entry = self.pending_launch_origins.remove(pos);
        Some((entry.rect, entry.output))
    }

    pub fn resolve_launch_origin(
        &mut self,
        app_id: Option<&str>,
        output_name: Option<&str>,
    ) -> Option<Rectangle<f64, Logical>> {
        self.prune_expired_launch_origins();
        if let Some(app_id) = app_id {
            let key = app_id.to_ascii_lowercase();
            if let Some(pos) = self.pending_launch_origins.iter().rposition(|entry| {
                entry.app_id.as_deref() == Some(key.as_str())
                    && (entry.output.is_none() || entry.output.as_deref() == output_name)
            }) {
                let entry = self.pending_launch_origins.remove(pos);
                return Some(entry.rect);
            }
        }
        self.lookup_app_origin(app_id, output_name)
    }

    pub fn lookup_app_origin(
        &self,
        app_id: Option<&str>,
        output_name: Option<&str>,
    ) -> Option<Rectangle<f64, Logical>> {
        let key = app_id?.to_ascii_lowercase();
        if let Some(out) = output_name {
            if let Some(rect) = self.app_origins.get(&(key.clone(), Some(out.to_owned()))) {
                return Some(*rect);
            }
        }
        self.app_origins.get(&(key, None)).copied()
    }


    /// Activates the pointer constraint if necessary according to the current pointer contents.
    ///
    /// Make sure the pointer location and contents are up to date before calling this.
    pub fn maybe_activate_pointer_constraint(&self) {
        let Some((surface, surface_loc)) = &self.pointer_contents.surface else {
            return;
        };

        let pointer = self.seat.get_pointer().unwrap();
        if Some(surface) != pointer.current_focus().as_ref() {
            return;
        }

        with_pointer_constraint(surface, &pointer, |constraint| {
            let Some(constraint) = constraint else { return };

            if constraint.is_active() {
                return;
            }

            // Constraint does not apply if not within region.
            if let Some(region) = constraint.region() {
                let pointer_pos = pointer.current_location();
                let pos_within_surface = pointer_pos - *surface_loc;
                if !region.contains(pos_within_surface.to_i32_round()) {
                    return;
                }
            }

            constraint.activate();
        });
    }

    pub fn focus_layer_surface_if_on_demand(&mut self, surface: Option<LayerSurface>) {
        if let Some(surface) = surface {
            if surface.cached_state().keyboard_interactivity
                == wlr_layer::KeyboardInteractivity::OnDemand
            {
                if self.layer_shell_on_demand_focus.as_ref() != Some(&surface) {
                    self.layer_shell_on_demand_focus = Some(surface);

                    // FIXME: granular.
                    self.queue_redraw_all();
                }

                return;
            }
        }

        // Something else got clicked, clear on-demand layer-shell focus.
        if self.layer_shell_on_demand_focus.is_some() {
            self.layer_shell_on_demand_focus = None;

            // FIXME: granular.
            self.queue_redraw_all();
        }
    }

    /// Tries to find and return the root shell surface for a given surface.
    ///
    /// I.e. for popups, this function will try to find the parent toplevel or layer surface. For
    /// regular subsurfaces, it will find the root surface.
    pub fn find_root_shell_surface(&self, surface: &WlSurface) -> WlSurface {
        let Some(root) = self.root_surface.get(surface) else {
            return surface.clone();
        };

        if let Some(popup) = self.popups.find_popup(root) {
            return find_popup_root_surface(&popup).unwrap_or_else(|_| root.clone());
        }

        root.clone()
    }

    #[cfg(feature = "dbus")]
    pub fn on_ipc_outputs_changed(&self) {
        let _span = tracy_client::span!("Niri::on_ipc_outputs_changed");

        let Some(dbus) = &self.dbus else { return };
        let Some(conn_display_config) = dbus.conn_display_config.clone() else {
            return;
        };

        let res = thread::Builder::new()
            .name("DisplayConfig MonitorsChanged Emitter".to_owned())
            .spawn(move || {
                use crate::dbus::mutter_display_config::DisplayConfig;
                let _span = tracy_client::span!("MonitorsChanged");
                let iface = match conn_display_config
                    .object_server()
                    .interface::<_, DisplayConfig>("/org/gnome/Mutter/DisplayConfig")
                {
                    Ok(iface) => iface,
                    Err(err) => {
                        warn!("error getting DisplayConfig interface: {err:?}");
                        return;
                    }
                };

                async_io::block_on(async move {
                    if let Err(err) = DisplayConfig::monitors_changed(iface.signal_emitter()).await
                    {
                        warn!("error emitting MonitorsChanged: {err:?}");
                    }
                });
            });

        if let Err(err) = res {
            warn!("error spawning a thread to send MonitorsChanged: {err:?}");
        }
    }

    pub fn handle_focus_follows_mouse(&mut self, new_focus: &PointContents) {
        let Some(ffm) = self.config.borrow().input.focus_follows_mouse else {
            return;
        };

        let pointer = &self.seat.get_pointer().unwrap();
        if pointer.is_grabbed() {
            return;
        }

        // Recompute the current pointer focus because we don't update it during animations.
        let current_focus = self.contents_under(pointer.current_location());

        if let Some(output) = &new_focus.output {
            if current_focus.output.as_ref() != Some(output) {
                self.layout.focus_output(output);
            }
        }

        // Skip focusing the window/layer when outputs-only=true
        if let Some(true) = ffm.outputs_only {
            return;
        }

        if let Some(window) = &new_focus.window {
            if !self.layout.is_overview_open() && current_focus.window.as_ref() != Some(window) {
                let (window, hit) = window;

                // Don't trigger focus-follows-mouse over the tab indicator.
                if matches!(hit, HitType::Activate { is_tab_indicator: true }) {
                    return;
                }

                if !self.layout.should_trigger_focus_follows_mouse_on(window) {
                    return;
                }

                if let Some(threshold) = ffm.max_scroll_amount {
                    if self.layout.scroll_amount_to_activate(window) > threshold.0 {
                        return;
                    }
                }

                self.layout.activate_window_without_raising(window);
                self.layer_shell_on_demand_focus = None;
            }
        }

        if let Some(layer) = &new_focus.layer {
            if current_focus.layer.as_ref() != Some(layer) {
                self.layer_shell_on_demand_focus = Some(layer.clone());
            }
        }
    }

    pub fn do_screen_transition(&mut self, renderer: &mut GlesRenderer, delay_ms: Option<u16>) {
        let _span = tracy_client::span!("Niri::do_screen_transition");

        self.update_render_elements(None);

        let textures: Vec<_> = self
            .output_state
            .keys()
            .cloned()
            .filter_map(|output| {
                let size = output.current_mode().unwrap().size;
                let transform = output.current_transform();

                let scale = Scale::from(output.current_scale().fractional_scale());
                let targets = [
                    RenderTarget::Output,
                    RenderTarget::Screencast,
                    RenderTarget::ScreenCapture,
                ];
                let textures = targets.map(|target| {
                    let ctx = RenderCtx {
                        renderer,
                        target,
                        xray: None,
                    };
                    let elements = self.render_to_vec(ctx, &output, false);
                    let elements = elements.iter().rev();

                    let res = render_to_texture(
                        renderer,
                        size,
                        scale,
                        transform,
                        Fourcc::Abgr8888,
                        elements,
                    );

                    if let Err(err) = &res {
                        warn!("error rendering output {}: {err:?}", output.name());
                    }

                    res
                });

                if textures.iter().any(|res| res.is_err()) {
                    return None;
                }

                let textures = textures.map(|res| {
                    let texture = res.unwrap().0;
                    TextureBuffer::from_texture(
                        renderer,
                        texture,
                        scale,
                        transform,
                        Vec::new(), // We want windows below to get frame callbacks.
                    )
                });

                Some((output, textures))
            })
            .collect();

        let delay = delay_ms.map_or(screen_transition::DELAY, |d| {
            Duration::from_millis(u64::from(d))
        });

        for (output, from_texture) in textures {
            let state = self.output_state.get_mut(&output).unwrap();
            state.screen_transition = Some(ScreenTransition::new(
                from_texture,
                delay,
                self.clock.clone(),
            ));
        }

        // We don't actually need to queue a redraw because the point is to freeze the screen for a
        // bit, and even if the delay was zero, we're drawing the same contents anyway.
    }

    pub fn recompute_window_rules(&mut self) {
        let _span = tracy_client::span!("Niri::recompute_window_rules");

        let changed = {
            let window_rules = &self.config.borrow().window_rules;

            for unmapped in self.unmapped_windows.values_mut() {
                let new_rules = ResolvedWindowRules::compute(
                    window_rules,
                    WindowRef::Unmapped(unmapped),
                    self.is_at_startup,
                );
                if let InitialConfigureState::Configured { rules, .. } = &mut unmapped.state {
                    *rules = new_rules;
                }
            }

            let mut windows = vec![];
            self.layout.with_windows_mut(|mapped, _| {
                if mapped.recompute_window_rules(window_rules, self.is_at_startup) {
                    windows.push(mapped.window.clone());
                }
            });
            let mut chrome_changed = false;
            for chrome in &mut self.column_chromes {
                if chrome
                    .mapped
                    .recompute_window_rules(window_rules, self.is_at_startup)
                {
                    chrome_changed = true;
                }
            }
            let changed = !windows.is_empty() || chrome_changed;
            for win in windows {
                self.layout.update_window(&win, None);
            }
            changed
        };

        if changed {
            // FIXME: granular.
            self.queue_redraw_all();
        }
    }

    pub fn recompute_layer_rules(&mut self) {
        let _span = tracy_client::span!("Niri::recompute_layer_rules");

        let mut changed = false;
        {
            let config = self.config.borrow();
            let rules = &config.layer_rules;

            for mapped in self.mapped_layer_surfaces.values_mut() {
                if mapped.recompute_layer_rules(rules, self.is_at_startup) {
                    changed = true;
                    mapped.update_config(&config);
                }
            }
        }

        if changed {
            // FIXME: granular.
            self.queue_redraw_all();
        }
    }

    pub fn reset_pointer_inactivity_timer(&mut self) {
        if self.pointer_inactivity_timer_got_reset {
            return;
        }

        let _span = tracy_client::span!("Niri::reset_pointer_inactivity_timer");

        if let Some(token) = self.pointer_inactivity_timer.take() {
            self.event_loop.remove(token);
        }

        let Some(timeout_ms) = self.config.borrow().cursor.hide_after_inactive_ms else {
            return;
        };

        let duration = Duration::from_millis(timeout_ms as u64);
        let timer = Timer::from_duration(duration);
        let token = self
            .event_loop
            .insert_source(timer, move |_, _, state| {
                state.niri.pointer_inactivity_timer = None;

                // If the pointer is already invisible, don't reset it back to Hidden causing one
                // frame of hover.
                if state.niri.pointer_visibility.is_visible() {
                    state.niri.pointer_visibility = PointerVisibility::Hidden;
                    state.niri.queue_redraw_all();
                }

                TimeoutAction::Drop
            })
            .unwrap();
        self.pointer_inactivity_timer = Some(token);

        self.pointer_inactivity_timer_got_reset = true;
    }

    pub fn notify_activity(&mut self) {
        if self.notified_activity_this_iteration {
            return;
        }

        let _span = tracy_client::span!("Niri::notify_activity");

        self.idle_notifier_state.notify_activity(&self.seat);

        self.notified_activity_this_iteration = true;
    }

    /// Apply a pending MRU commit immediately.
    ///
    /// Called for example on keyboard events that reach the active window, which immediately adds
    /// it to the MRU.
    pub fn mru_apply_keyboard_commit(&mut self) {
        let Some(pending) = self.pending_mru_commit.take() else {
            return;
        };
        self.event_loop.remove(pending.token);

        if let Some(window) = self
            .layout
            .workspaces_mut()
            .flat_map(|ws| ws.windows_mut())
            .find(|w| w.id() == pending.id)
        {
            window.set_focus_timestamp(pending.stamp);
        }
    }
}
