use super::*;

impl Niri {
    /// Schedules an immediate redraw on all outputs if one is not already scheduled.
    pub fn queue_redraw_all(&mut self) {
        for state in self.output_state.values_mut() {
            state.redraw_state = mem::take(&mut state.redraw_state).queue_redraw();
        }
    }

    /// Schedules an immediate redraw if one is not already scheduled.
    pub fn queue_redraw(&mut self, output: &Output) {
        let state = self.output_state.get_mut(output).unwrap();
        state.redraw_state = mem::take(&mut state.redraw_state).queue_redraw();
    }

    pub fn redraw_queued_outputs(&mut self, backend: &mut Backend) {
        let _span = tracy_client::span!("Niri::redraw_queued_outputs");

        while let Some((output, _)) = self.output_state.iter().find(|(_, state)| {
            matches!(
                state.redraw_state,
                RedrawState::Queued | RedrawState::WaitingForEstimatedVBlankAndQueued(_)
            )
        }) {
            trace!("redrawing output");
            let output = output.clone();
            self.redraw(backend, &output);
        }
    }

    pub fn render_pointer<R: NiriRenderer>(
        &self,
        renderer: &mut R,
        output: &Output,
        push: &mut dyn FnMut(PointerRenderElements<R>),
    ) {
        let _span = tracy_client::span!("Niri::render_pointer");
        let output_scale = output.current_scale();
        let output_pos = self.global_space.output_geometry(output).unwrap().loc;

        // Check whether we need to draw the tablet cursor or the regular cursor.
        let pointer_pos = self
            .tablet_cursor_location
            .unwrap_or_else(|| self.seat.get_pointer().unwrap().current_location());
        let pointer_pos = pointer_pos - output_pos.to_f64();

        // Get the render cursor to draw.
        let cursor_scale = output_scale.integer_scale();
        let render_cursor = self.cursor_manager.get_render_cursor(cursor_scale);

        let output_scale = Scale::from(output.current_scale().fractional_scale());

        match render_cursor {
            RenderCursor::Hidden => (),
            RenderCursor::Surface { surface, hotspot } => {
                let pointer_pos =
                    (pointer_pos - hotspot.to_f64()).to_physical_precise_round(output_scale);

                push_elements_from_surface_tree(
                    renderer,
                    &surface,
                    pointer_pos,
                    output_scale,
                    1.,
                    Kind::Cursor,
                    &mut |elem| push(elem.into()),
                );
            }
            RenderCursor::Named {
                icon,
                scale,
                cursor,
            } => {
                let (idx, frame) = cursor.frame(self.start_time.elapsed().as_millis() as u32);
                let hotspot = XCursor::hotspot(frame).to_logical(scale);
                let pointer_pos =
                    (pointer_pos - hotspot.to_f64()).to_physical_precise_round(output_scale);

                let texture = self.cursor_texture_cache.get(icon, scale, &cursor, idx);
                match MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    pointer_pos,
                    &texture,
                    None,
                    None,
                    None,
                    Kind::Cursor,
                ) {
                    Ok(element) => push(element.into()),
                    Err(err) => {
                        warn!("error importing a cursor texture: {err:?}");
                    }
                }
            }
        }

        if let Some(dnd_icon) = self.dnd_icon.as_ref() {
            let pointer_pos =
                (pointer_pos + dnd_icon.offset.to_f64()).to_physical_precise_round(output_scale);
            push_elements_from_surface_tree(
                renderer,
                &dnd_icon.surface,
                pointer_pos,
                output_scale,
                1.,
                Kind::ScanoutCandidate,
                &mut |elem| push(elem.into()),
            );
        }
    }

    /// Checks if the pointer should be included on a window cast or screenshot.
    ///
    /// Returns `(cursor_global_pos, win_pos)` if the pointer should be included, or `None`
    /// otherwise.
    pub fn pointer_pos_for_window_cast(
        &self,
        mapped: &Mapped,
    ) -> Option<(Point<f64, Logical>, Point<f64, Logical>)> {
        // Tablet cursor.
        if let Some(tablet_pos) = self.tablet_cursor_location {
            let contents = self.contents_under(tablet_pos);
            if let Some((w, HitType::Input { win_pos })) = contents.window {
                if w == mapped.window {
                    // Tablet tools don't currently expose current focus, and don't currently
                    // have grabs. When those are implemented, this branch should be adjusted
                    // to look more similar to the branch below.
                    return Some((tablet_pos, win_pos));
                }
            }
        }
        // Regular cursor.
        else if let Some((w, HitType::Input { win_pos })) = &self.pointer_contents.window {
            if w == &mapped.window {
                // Grabs can modify the pointer focus, making it different from
                // pointer_contents. Notably, gestures like Mod+MMB will remove the pointer
                // focus, and ClickGrab will keep pointer focus on the clicked window even
                // while it's moving over a different window.
                //
                // So, double-check that current_focus() (after grabs) also matches the pointer
                // contents.
                let pointer = self.seat.get_pointer().unwrap();

                // The DnD grab is a bit special because it has its own focus (data device)
                // while the pointer focus is cleared. That focus is not currently exposed from
                // Smithay, and showing DnD icons on window screenshots seems useful, so let's
                // just allow it during DnD grabs.
                let is_dnd_grab = pointer
                    .with_grab(|_, grab| State::is_dnd_grab(grab.as_any()))
                    .unwrap_or(false);

                let current_focus_matches = is_dnd_grab
                    || pointer
                        .current_focus()
                        .map(|focused| self.find_root_shell_surface(&focused))
                        .is_some_and(|focused| mapped.is_wl_surface(&focused));
                if current_focus_matches {
                    // We don't check for pointer visibility because it can only be Visible or
                    // Hidden, and never Disabled (then it wouldn't have focus). Even when the
                    // pointer is Hidden, we want to render it, since the user explicitly
                    // requested show_pointer = true, and otherwise there's no easy way to
                    // screenshot a window with pointer with hide-when-typing because pressing
                    // the screenshot bind will hide the pointer.
                    return Some((pointer.current_location(), *win_pos));
                }
            }
        }

        None
    }


    fn render_column_chromes<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        output: &Output,
        output_scale: Scale<f64>,
        push: &mut dyn FnMut(OutputRenderElements<R>),
    ) {
        let mut visible: Vec<(&ColumnChrome, ColumnChromeRenderInfo)> = Vec::new();
        for chrome in self.column_chromes.iter().rev() {
            if let Some(info) = self.layout.column_chrome_render_info(output, chrome.col_id) {
                visible.push((chrome, info));
            }
        }
        if visible.is_empty() {
            return;
        }

        // Render column chrome popups on top of all chrome surfaces and windows.
        for (chrome, info) in &visible {
            let alpha = chrome.mapped.rules().opacity.unwrap_or(1.).clamp(0., 1.);
            let xray_pos = XrayPos::new(info.workspace_geo.loc, info.overview_zoom)
                .offset(info.workspace_rect.loc);
            chrome.mapped.render_popups(
                ctx.r(),
                info.workspace_rect.loc,
                output_scale,
                alpha,
                xray_pos,
                &mut |elem| {
                    if let Some(elem) = scale_relocate_crop(
                        elem,
                        output_scale,
                        info.overview_zoom,
                        info.workspace_geo,
                    ) {
                        push(OutputRenderElements::ColumnChrome(elem));
                    }
                },
            );
        }

        // Render chrome surfaces and their backdrop blur (m3-glass.glsl) locked to workspace coords.
        for (chrome, info) in &visible {
            let rules = chrome.mapped.rules();
            let alpha = rules.opacity.unwrap_or(1.).clamp(0., 1.);
            let xray_pos = XrayPos::new(info.workspace_geo.loc, info.overview_zoom)
                .offset(info.workspace_rect.loc);

            chrome.mapped.render_normal(
                ctx.r(),
                info.workspace_rect.loc,
                output_scale,
                alpha,
                &mut |elem| {
                    if let Some(elem) = scale_relocate_crop(
                        elem,
                        output_scale,
                        info.overview_zoom,
                        info.workspace_geo,
                    ) {
                        push(OutputRenderElements::ColumnChrome(elem));
                    }
                },
            );

            let win_geo_size = chrome.mapped.window.geometry().size.to_f64();
            let bg_size = if win_geo_size.w > 0. && win_geo_size.h > 0. {
                win_geo_size
            } else {
                info.workspace_rect.size
            };
            let bg_geo = Rectangle::new(info.workspace_rect.loc, bg_size);
            let mut radius = rules.geometry_corner_radius.unwrap_or_default();
            if chrome.slot.gap <= 0.0 {
                match chrome.slot.edge {
                    sauce_compositor_config::TabIndicatorPosition::Top => {
                        radius.bottom_left = 0.;
                        radius.bottom_right = 0.;
                    }
                    sauce_compositor_config::TabIndicatorPosition::Bottom => {
                        radius.top_left = 0.;
                        radius.top_right = 0.;
                    }
                    sauce_compositor_config::TabIndicatorPosition::Left => {
                        radius.top_right = 0.;
                        radius.bottom_right = 0.;
                    }
                    sauce_compositor_config::TabIndicatorPosition::Right => {
                        radius.top_left = 0.;
                        radius.bottom_left = 0.;
                    }
                }
            }
            let radius = radius.fit_to(bg_geo.size.w as f32, bg_geo.size.h as f32);
            let clip_to_geometry = rules.clip_to_geometry == Some(true);

            chrome.mapped.render_background_effect(
                ctx.as_gles(),
                bg_geo,
                output_scale.x,
                clip_to_geometry,
                Scale::from((1.0, 1.0)),
                radius,
                xray_pos,
                &mut |elem| {
                    if let Some(elem) = scale_relocate_crop(
                        elem,
                        output_scale,
                        info.overview_zoom,
                        info.workspace_geo,
                    ) {
                        push(OutputRenderElements::ColumnChromeBackdrop(elem));
                    }
                },
            );
        }
    }

    pub fn advance_animations(&mut self) {
        let _span = tracy_client::span!("Niri::advance_animations");

        self.layout.advance_animations();

        for state in self.output_state.values_mut() {
            if let Some(transition) = &mut state.screen_transition {
                if transition.is_done() {
                    state.screen_transition = None;
                }
            }
            state.closing_layers.retain(|c| !c.is_done());
        }
    }


    pub fn update_render_elements(&mut self, output: Option<&Output>) {
        self.update_xray_render_elements(output);
        let cursor_pos = self.seat.get_pointer().map(|p| p.current_location());
        self.layout.set_cursor_pos(cursor_pos);
        self.layout.update_render_elements(output);

        for (out, state) in self.output_state.iter_mut() {
            if output.is_none_or(|output| out == output) {
                let scale = Scale::from(out.current_scale().fractional_scale());
                let transform = out.current_transform();

                if let Some(transition) = &mut state.screen_transition {
                    transition.update_render_elements(scale, transform);
                }

                let layer_map = layer_map_for_output(out);
                for surface in layer_map.layers() {
                    let Some(mapped) = self.mapped_layer_surfaces.get_mut(surface) else {
                        continue;
                    };
                    let Some(geo) = layer_map.layer_geometry(surface) else {
                        continue;
                    };

                    mapped.update_render_elements(geo.size.to_f64());
                }
            }
        }
    }

    // Updates only those render elements that go in the xray buffer.
    pub fn update_xray_render_elements(&mut self, output: Option<&Output>) {
        for (out, state) in self.output_state.iter_mut() {
            if output.is_none_or(|output| out == output) {
                let scale = Scale::from(out.current_scale().fractional_scale());
                let mode = out.current_mode().unwrap();
                let transform = out.current_transform();
                let size = transform.transform_size(mode.size);

                state.xray.workspaces.clear();
                let mon = self.layout.monitor_for_output(out).unwrap();
                for (ws, geo) in mon.workspaces_with_render_geo() {
                    let bg_color = ws.render_background().color();
                    state.xray.workspaces.push((geo, bg_color));
                }
                state.xray.backdrop_color = state.backdrop_buffer.color();
                let blur_options = BlurOptions::from(self.config.borrow().blur);
                for buf in &state.xray.background {
                    let mut buffer = buf.borrow_mut();
                    buffer.update_size(size, scale);
                    buffer.update_blur_options(blur_options);
                }
                for buf in &state.xray.backdrop {
                    let mut buffer = buf.borrow_mut();
                    buffer.update_size(size, scale);
                    buffer.update_blur_options(blur_options);
                }

                let layer_map = layer_map_for_output(out);
                for surface in layer_map.layers_on(Layer::Background) {
                    let Some(mapped) = self.mapped_layer_surfaces.get_mut(surface) else {
                        continue;
                    };
                    let Some(geo) = layer_map.layer_geometry(surface) else {
                        continue;
                    };

                    mapped.update_render_elements(geo.size.to_f64());
                }
            }
        }
    }

    pub fn update_shaders(&mut self) {
        self.layout.update_shaders();

        for mapped in self.mapped_layer_surfaces.values_mut() {
            mapped.update_shaders();
        }
    }

    pub fn render_to_vec<R: NiriRenderer>(
        &self,
        ctx: RenderCtx<R>,
        output: &Output,
        include_pointer: bool,
    ) -> Vec<OutputRenderElements<R>> {
        let mut elements = Vec::new();
        self.render(ctx, output, include_pointer, &mut |elem| {
            elements.push(elem)
        });
        elements
    }

    pub fn render<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        output: &Output,
        include_pointer: bool,
        push: &mut dyn FnMut(OutputRenderElements<R>),
    ) {
        let _span = tracy_client::span!("Niri::render");

        if ctx.target == RenderTarget::Output {
            if let Some(preview) = self.config.borrow().debug.preview_render {
                ctx.target = match preview {
                    PreviewRender::Screencast => RenderTarget::Screencast,
                    PreviewRender::ScreenCapture => RenderTarget::ScreenCapture,
                };
            }
        }

        self.fill_xray_elements(ctx.as_gles(), output);

        // Reborrow to shorten lifetime to be able to put in xray.
        let mut ctx = ctx.r();
        let state = self.output_state.get(output).unwrap();
        ctx.xray = Some(&state.xray);

        self.render_inner(ctx, output, include_pointer, push);

        self.clear_xray_elements(output);
    }

    fn render_inner<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        output: &Output,
        include_pointer: bool,
        push: &mut dyn FnMut(OutputRenderElements<R>),
    ) {
        let state = self.output_state.get(output).unwrap();
        let output_scale = Scale::from(output.current_scale().fractional_scale());

        let push = if self.debug_draw_opaque_regions {
            &mut move |elem| {
                push_opaque_regions(&elem, output_scale, push);
                push(elem);
            }
        } else {
            push
        };

        // The pointer goes on the top.
        if include_pointer && self.pointer_visibility.is_visible() {
            self.render_pointer(ctx.renderer, output, &mut |elem| push(elem.into()));
        }

        // Next, the screen transition texture.
        {
            if let Some(transition) = &state.screen_transition {
                push(transition.render(ctx.target).into());
            }
        }

        // If the session is locked, draw the lock surface.
        if self.is_locked() {
            if let Some(surface) = state.lock_surface.as_ref() {
                push_elements_from_surface_tree(
                    ctx.renderer,
                    surface.wl_surface(),
                    Point::new(0, 0),
                    output_scale,
                    1.,
                    Kind::ScanoutCandidate,
                    &mut |elem| push(elem.into()),
                );
            }

            // Draw the solid color background.
            push(
                SolidColorRenderElement::from_buffer(
                    &state.lock_color_buffer,
                    (0., 0.),
                    1.,
                    Kind::Unspecified,
                )
                .into(),
            );

            return;
        }

        // Prepare the background elements.
        let backdrop = SolidColorRenderElement::from_buffer(
            &state.backdrop_buffer,
            (0., 0.),
            1.,
            Kind::Unspecified,
        )
        .into();

        // Don't draw the focus ring on the workspaces while interactively moving above those
        // workspaces, since the interactively-moved window already has a focus ring.
        let focus_ring = !self.layout.interactive_move_is_moving_above_output(output);

        // Get monitor elements.
        let mon = self.layout.monitor_for_output(output).unwrap();
        let zoom = mon.overview_zoom();

        // Get layer-shell elements.
        let layer_map = layer_map_for_output(output);
        let closing_layers = &self.output_state.get(output).unwrap().closing_layers;

        // We use macros instead of closures to avoid borrowing issues (renderer and push() go
        // into different functions).
        macro_rules! push_popups_from_layer {
            ($layer:expr, $ns:expr, $xray_pos:expr, $backdrop:expr, $push:expr) => {{
                self.render_layer_popups(
                    ctx.r(),
                    $ns,
                    &layer_map,
                    $layer,
                    $xray_pos,
                    $backdrop,
                    $push,
                );
            }};
            ($layer:expr, true) => {{
                push_popups_from_layer!($layer, None, XrayPos::default(), true, &mut |elem| push(
                    elem.into()
                ));
            }};
            ($layer:expr, $ns:expr, $xray_pos:expr, $push:expr) => {{
                push_popups_from_layer!($layer, $ns, $xray_pos, false, $push);
            }};
            ($layer:expr) => {{
                push_popups_from_layer!($layer, None, XrayPos::default(), false, &mut |elem| push(
                    elem.into()
                ));
            }};
        }
        macro_rules! push_normal_from_layer {
            ($layer:expr, $ns:expr, $xray_pos:expr, $backdrop:expr, $push:expr) => {{
                self.render_layer_normal(
                    ctx.r(),
                    $ns,
                    &layer_map,
                    $layer,
                    $xray_pos,
                    $backdrop,
                    closing_layers,
                    $push,
                );
            }};
            ($layer:expr, true) => {{
                push_normal_from_layer!($layer, None, XrayPos::default(), true, &mut |elem| {
                    push(elem.into())
                });
            }};
            ($layer:expr, $ns:expr, $xray_pos:expr, $push:expr) => {{
                push_normal_from_layer!($layer, $ns, $xray_pos, false, $push);
            }};
            ($layer:expr) => {{
                push_normal_from_layer!($layer, None, XrayPos::default(), false, &mut |elem| {
                    push(elem.into())
                });
            }};
        }

        // The overlay layer elements go next.
        push_popups_from_layer!(Layer::Overlay);
        push_normal_from_layer!(Layer::Overlay);

        // When rendering above the top layer, we put the regular monitor elements first.
        // Otherwise, we will render all layer-shell pop-ups and the top layer on top.
        if mon.render_above_top_layer() {
            self.layout
                .render_interactive_move_for_output(ctx.r(), output, &mut |elem| push(elem.into()));

            mon.render_insert_hint_between_workspaces(ctx.renderer, &mut |elem| push(elem.into()));

            mon.render_workspaces(ctx.r(), focus_ring, &mut |elem| push(elem.into()));

            // Draw only the background layer, matching fill_xray_elements(). The idea is that with
            // transparent fullscreen backdrop, the fullscreen window having or not having xray
            // shouldn't change the visuals. This seems to match the visual intent people have when
            // using a transparent fullscreen backdrop.
            push_normal_from_layer!(Layer::Background);

            // We don't expect more than one workspace when render_above_top_layer().
            if let Some((ws, _geo)) = mon.workspaces_with_render_geo().next() {
                push(ws.render_background().into());
            }
        } else {
            push_popups_from_layer!(Layer::Top);
            push_normal_from_layer!(Layer::Top);

            self.layout
                .render_interactive_move_for_output(ctx.r(), output, &mut |elem| push(elem.into()));

            mon.render_insert_hint_between_workspaces(ctx.renderer, &mut |elem| push(elem.into()));

            // Macro instead of closure to avoid borrowing push().
            macro_rules! process {
                ($geo:expr) => {{
                    &mut |elem| {
                        if let Some(elem) = scale_relocate_crop(elem, output_scale, zoom, $geo) {
                            push(elem.into());
                        }
                    }
                }};
            }

            for (ws, geo) in mon.workspaces_with_render_geo() {
                let ns = Some(ws.id().get() as usize);
                let xray_pos = XrayPos::new(geo.loc, zoom);
                push_popups_from_layer!(Layer::Bottom, ns, xray_pos, process!(geo));
                push_popups_from_layer!(Layer::Background, ns, xray_pos, process!(geo));
            }

            self.render_column_chromes(ctx.r(), output, output_scale, push);

            mon.render_workspaces(ctx.r(), focus_ring, &mut |elem| push(elem.into()));

            for (ws, geo) in mon.workspaces_with_render_geo() {
                // The render element namespace. This will be set to the workspace index for
                // elements duplicated across workspaces (i.e. background and bottom layers) in
                // order to have their non-xray framebuffer effects separated from each other.
                //
                // This doesn't have to correspond exactly to workspace id or idx, the only
                // requirement is that there's only one framebuffer effect element with a given id +
                // namespace on the frame at once. Id + namespace is used as the cache key in the
                // damage tracker.
                let ns = Some(ws.id().get() as usize);
                let xray_pos = XrayPos::new(geo.loc, zoom);
                push_normal_from_layer!(Layer::Bottom, ns, xray_pos, process!(geo));
                push_normal_from_layer!(Layer::Background, ns, xray_pos, process!(geo));

                process!(geo)(ws.render_background());
            }
        }

        mon.render_workspace_shadows(ctx.renderer, &mut |elem| push(elem.into()));

        // Then the backdrop.
        push_popups_from_layer!(Layer::Background, true);
        push_normal_from_layer!(Layer::Background, true);

        push(backdrop);
    }

    pub fn fill_xray_elements(&self, mut ctx: RenderCtx<GlesRenderer>, output: &Output) {
        let _span = tracy_client::span!("Niri::fill_xray_elements");

        // Make sure the xrayed elements themselves cannot use xray by mistake.
        ctx.xray = None;

        let state = self.output_state.get(output).unwrap();
        let xray = &state.xray;
        let layer_map = layer_map_for_output(output);

        // FIXME: it would be cool to call this code on-demand. It's even relatively simple to do:
        // move this function to after the render_inner() call, check if
        // Rc::strong_count(&xray.background) > 1, and only then construct the elements. This way,
        // only if something referenced the xray buffer will the elements get constructed.
        //
        // Unfortunately, currently this runs into an important limitation: offscreens are rendered
        // immediately deep inside render_inner(), and when they are, they already need the xray
        // elements filled.
        //
        // Perhaps in the future when offscreen rendering becomes on-demand, this optimization will
        // be possible.

        let mut buffer = xray.background[ctx.target as usize].borrow_mut();
        {
            let elements = buffer.elements();
            elements.clear();
            self.render_layer_normal(
                ctx.r(),
                None,
                &layer_map,
                Layer::Background,
                XrayPos::default(),
                false,
                &[],
                &mut |elem| elements.push(elem.into()),
            );
            // Avoid unused capacity remaining forever.
            elements.shrink_to_fit();
        }

        let mut buffer = xray.backdrop[ctx.target as usize].borrow_mut();
        {
            let elements = buffer.elements();
            elements.clear();
            self.render_layer_normal(
                ctx.r(),
                None,
                &layer_map,
                Layer::Background,
                XrayPos::default(),
                true,
                &[],
                &mut |elem| elements.push(elem.into()),
            );
            // Avoid unused capacity remaining forever.
            elements.shrink_to_fit();
        }
    }

    pub fn clear_xray_elements(&self, output: &Output) {
        let state = self.output_state.get(output).unwrap();
        let xray = &state.xray;

        // Clear the xray elements for all render targets after all rendering that could use them
        // did so.
        for buf in &xray.background {
            buf.borrow_mut().elements().clear();
        }
        for buf in &xray.backdrop {
            buf.borrow_mut().elements().clear();
        }
    }

    /// Checks if any background layer surface has `block_out_from` set.
    pub fn has_blocked_out_background_layers(&self, output: &Output) -> bool {
        let layer_map = layer_map_for_output(output);
        for for_backdrop in [false, true] {
            for (mapped, _geo) in
                self.layers_in_render_order(&layer_map, Layer::Background, for_backdrop)
            {
                if mapped.rules().block_out_from.is_some() {
                    return true;
                }
            }
        }
        false
    }

    fn layers_in_render_order<'a>(
        &'a self,
        layer_map: &'a LayerMap,
        layer: Layer,
        for_backdrop: bool,
    ) -> impl Iterator<Item = (&'a MappedLayer, Rectangle<i32, Logical>)> {
        // LayerMap returns layers in reverse stacking order.
        layer_map.layers_on(layer).rev().filter_map(move |surface| {
            let mapped = self.mapped_layer_surfaces.get(surface)?;

            if for_backdrop != mapped.place_within_backdrop() {
                return None;
            }

            let geo = layer_map.layer_geometry(surface)?;
            Some((mapped, geo))
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_layer_normal<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        ns: Option<usize>,
        layer_map: &LayerMap,
        layer: Layer,
        xray_pos: XrayPos,
        for_backdrop: bool,
        closing_layers: &[ClosingLayer],
        push: &mut dyn FnMut(LayerSurfaceRenderElement<R>),
    ) {
        for (mapped, geo) in self.layers_in_render_order(layer_map, layer, for_backdrop) {
            let loc = geo.loc.to_f64();
            let xray_pos = xray_pos.offset(loc);
            mapped.render_normal(ctx.r(), ns, loc, xray_pos, push);
        }
        for closing in closing_layers {
            if !closing.is_done()
                && closing.layer == layer
                && closing.place_within_backdrop == for_backdrop
            {
                closing.render(ctx.r(), ns, xray_pos, push);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_layer_popups<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        ns: Option<usize>,
        layer_map: &LayerMap,
        layer: Layer,
        xray_pos: XrayPos,
        for_backdrop: bool,
        push: &mut dyn FnMut(LayerSurfaceRenderElement<R>),
    ) {
        for (mapped, geo) in self.layers_in_render_order(layer_map, layer, for_backdrop) {
            let loc = geo.loc.to_f64();
            let xray_pos = xray_pos.offset(loc);
            mapped.render_popups(ctx.r(), ns, loc, xray_pos, push);
        }
    }

    fn redraw(&mut self, backend: &mut Backend, output: &Output) {
        let _span = tracy_client::span!("Niri::redraw");

        // Verify our invariant.
        let state = self.output_state.get_mut(output).unwrap();
        assert!(matches!(
            state.redraw_state,
            RedrawState::Queued | RedrawState::WaitingForEstimatedVBlankAndQueued(_)
        ));

        let target_presentation_time = state.frame_clock.next_presentation_time();

        // Freeze the clock at the target time.
        self.clock.set_unadjusted(target_presentation_time);

        self.update_render_elements(Some(output));

        let mut res = RenderResult::Skipped;
        if self.monitors_active {
            let state = self.output_state.get_mut(output).unwrap();
            state.unfinished_animations_remain = self.layout.are_animations_ongoing(Some(output));
            state.unfinished_animations_remain |= state.screen_transition.is_some();
            state.unfinished_animations_remain |= !state.closing_layers.is_empty();

            // Also keep redrawing if the current cursor is animated.
            state.unfinished_animations_remain |= self
                .cursor_manager
                .is_current_cursor_animated(output.current_scale().integer_scale());

            // Also check layer surfaces.
            if !state.unfinished_animations_remain {
                state.unfinished_animations_remain |= layer_map_for_output(output)
                    .layers()
                    .filter_map(|surface| self.mapped_layer_surfaces.get(surface))
                    .any(|mapped| mapped.are_animations_ongoing());
            }

            // Render.
            res = backend.render(self, output, target_presentation_time);

            // Re-check animations that may have been spawned lazily during render (e.g. popup
            // open/close animations triggered inside `render_popups()`), otherwise the output can
            // go idle after Frame 0 of a popup close when clicking a static trigger button!
            let state = self.output_state.get_mut(output).unwrap();
            if !state.unfinished_animations_remain {
                state.unfinished_animations_remain |=
                    self.layout.are_animations_ongoing(Some(output));
                state.unfinished_animations_remain |= !state.closing_layers.is_empty();
                state.unfinished_animations_remain |= layer_map_for_output(output)
                    .layers()
                    .filter_map(|surface| self.mapped_layer_surfaces.get(surface))
                    .any(|mapped| mapped.are_animations_ongoing());
            }
        }

        let is_locked = self.is_locked();
        let state = self.output_state.get_mut(output).unwrap();

        if res == RenderResult::Skipped {
            // Update the redraw state on failed render.
            state.redraw_state = if let RedrawState::WaitingForEstimatedVBlank(token)
            | RedrawState::WaitingForEstimatedVBlankAndQueued(token) =
                state.redraw_state
            {
                RedrawState::WaitingForEstimatedVBlank(token)
            } else {
                RedrawState::Idle
            };
        }

        // Update the lock render state on successful render, or if monitors are inactive. When
        // monitors are inactive on a TTY, they have no framebuffer attached, so no sensitive data
        // from a last render will be visible.
        if res != RenderResult::Skipped || !self.monitors_active {
            state.lock_render_state = if is_locked {
                LockRenderState::Locked
            } else {
                LockRenderState::Unlocked
            };
        }

        // If we're in process of locking the session, check if the requirements were met.
        match mem::take(&mut self.lock_state) {
            LockState::Locking(confirmation) => {
                if state.lock_render_state == LockRenderState::Unlocked {
                    // We needed to render a locked frame on this output but failed.
                    self.unlock();
                } else {
                    // Check if all outputs are now locked.
                    let all_locked = self
                        .output_state
                        .values()
                        .all(|state| state.lock_render_state == LockRenderState::Locked);

                    if all_locked {
                        // All outputs are locked, report success.
                        let lock = confirmation.ext_session_lock().clone();
                        confirmation.lock();
                        self.lock_state = LockState::Locked(lock);
                    } else {
                        // Still waiting for other outputs.
                        self.lock_state = LockState::Locking(confirmation);
                    }
                }
            }
            lock_state => self.lock_state = lock_state,
        }

        self.refresh_on_demand_vrr(backend, output);

        // Send the frame callbacks.
        //
        // FIXME: The logic here could be a bit smarter. Currently, during an animation, the
        // surfaces that are visible for the very last frame (e.g. because the camera is moving
        // away) will receive frame callbacks, and the surfaces that are invisible but will become
        // visible next frame will not receive frame callbacks (so they will show stale contents for
        // one frame). We could advance the animations for the next frame and send frame callbacks
        // according to the expected new positions.
        //
        // However, this should probably be restricted to sending frame callbacks to more surfaces,
        // to err on the safe side.
        self.send_frame_callbacks(output);
        backend.with_primary_renderer(|renderer| {
            #[cfg(feature = "xdp-gnome-screencast")]
            {
                // Render and send to PipeWire screencast streams.
                self.render_for_screen_cast(renderer, output, target_presentation_time);

                // FIXME: when a window is hidden, it should probably still receive frame callbacks
                // and get rendered for screen cast. This is currently
                // unimplemented, but happens to work by chance, since output
                // redrawing is more eager than it should be.
                self.render_windows_for_screen_cast(renderer, output, target_presentation_time);
            }

            self.render_for_screencopy_with_damage(renderer, output);
            self.render_for_image_copy_capture(renderer, output, target_presentation_time);
            self.render_windows_for_image_copy_capture(renderer, output, target_presentation_time);
            self.render_for_image_copy_cursor_capture(renderer, output, target_presentation_time);
        });
    }

    pub fn refresh_on_demand_vrr(&mut self, backend: &mut Backend, output: &Output) {
        let _span = tracy_client::span!("Niri::refresh_on_demand_vrr");

        let name = output.user_data().get::<OutputName>().unwrap();
        let on_demand = self
            .config
            .borrow()
            .outputs
            .find(name)
            .is_some_and(|output| output.is_vrr_on_demand());
        if !on_demand {
            return;
        }

        // Check for fullscreen-only VRR first as that's cheaper.
        let mon = self.layout.monitor_for_output(output).unwrap();
        // We allow the overlay layer and floating windows for this check
        // so VRR keeps working with overlays.
        let current = mon
            .fullscreen_window_above_top_layer()
            .is_some_and(|mapped| {
                mapped.rules().variable_refresh_rate == Some(VrrRule::FullscreenOnly)
            });

        let current = current
            || self.layout.windows_for_output(output).any(|mapped| {
                mapped.rules().variable_refresh_rate == Some(VrrRule::On) && {
                    let mut visible = false;
                    mapped.window.with_surfaces(|surface, states| {
                        if visible {
                            // Skip checking.
                            return;
                        }

                        if surface_primary_scanout_output(surface, states).as_ref() == Some(output)
                        {
                            visible = true;
                        }
                    });
                    visible
                }
            });

        backend.set_output_on_demand_vrr(self, output, current);
    }

    pub fn update_primary_scanout_output(
        &self,
        output: &Output,
        render_element_states: &RenderElementStates,
    ) {
        // FIXME: potentially tweak the compare function. The default one currently always prefers a
        // higher refresh-rate output, which is not always desirable (i.e. with a very small
        // overlap).
        //
        // While we only have cursors and DnD icons crossing output boundaries though, it doesn't
        // matter all that much.
        if let CursorImageStatus::Surface(surface) = &self.cursor_manager.cursor_image() {
            with_surface_tree_downward(
                surface,
                (),
                |_, _, _| TraversalAction::DoChildren(()),
                |surface, states, _| {
                    update_surface_primary_scanout_output(
                        surface,
                        output,
                        states,
                        None,
                        render_element_states,
                        default_primary_scanout_output_compare,
                    );
                },
                |_, _, _| true,
            );
        }

        if let Some(surface) = self.dnd_icon.as_ref().map(|icon| &icon.surface) {
            with_surface_tree_downward(
                surface,
                (),
                |_, _, _| TraversalAction::DoChildren(()),
                |surface, states, _| {
                    update_surface_primary_scanout_output(
                        surface,
                        output,
                        states,
                        None,
                        render_element_states,
                        default_primary_scanout_output_compare,
                    );
                },
                |_, _, _| true,
            );
        }

        // We're only updating the current output's windows and layer surfaces. This should be fine
        // as in niri they can only be rendered on a single output at a time.
        //
        // The reason to do this at all is that it keeps track of whether the surface is visible or
        // not in a unified way with the pointer surfaces, which makes the logic elsewhere simpler.

        for mapped in self.layout.windows_for_output(output) {
            let win = &mapped.window;
            let offscreen_data = mapped.offscreen_data();
            let offscreen_data = offscreen_data.as_ref();

            win.with_surfaces(|surface, states| {
                let primary_scanout_output = states
                    .data_map
                    .get_or_insert_threadsafe(Mutex::<PrimaryScanoutOutput>::default);
                let mut primary_scanout_output = primary_scanout_output.lock().unwrap();

                let mut id = Id::from_wayland_resource(surface);

                if let Some(data) = offscreen_data {
                    // We have offscreen data; it's likely that all surfaces are on it.
                    if data.states.element_was_presented(id.clone()) {
                        // If the surface was presented to the offscreen, use the offscreen's id.
                        id = data.id.clone();
                    }

                    // If we the surface wasn't presented to the offscreen it can mean:
                    //
                    // - The surface was invisible. For example, it's obscured by another surface on
                    //   the offscreen, or simply isn't mapped.
                    // - The surface is rendered separately from the offscreen, for example: popups
                    //   during the window resize animation.
                    //
                    // In both of these cases, using the original surface element id and the
                    // original states is the correct thing to do. We may find the surface in the
                    // original states (in the second case). Either way, we definitely know it is
                    // *not* in the offscreen, and we won't miss it.
                    //
                    // There's one edge case: if the surface is both in the offscreen and separate,
                    // and the offscreen itself is invisible, while the separate surface is
                    // visible. In this case we'll currently mark the surface as invisible. We
                    // don't really use offscreens like that however, and if we start, it's easy
                    // enough to fix (need an extra check).
                }

                primary_scanout_output.update_from_render_element_states(
                    id,
                    output,
                    None,
                    render_element_states,
                    |_, _, output, _| output,
                );
            });
        }

        for chrome in &self.column_chromes {
            if self
                .layout
                .column_chrome_render_info(output, chrome.col_id)
                .is_none()
            {
                continue;
            }
            chrome.mapped.window.with_surfaces(|surface, states| {
                update_surface_primary_scanout_output(
                    surface,
                    output,
                    states,
                    None,
                    render_element_states,
                    |_, _, output, _| output,
                );
            });
        }

        let xray = &self.output_state[output].xray;
        let xray_bg = xray.background[RenderTarget::Output as usize].borrow();
        let xray_bd = xray.backdrop[RenderTarget::Output as usize].borrow();

        for layer in layer_map_for_output(output).layers() {
            let surface = layer.wl_surface();
            let is_background = layer.layer() == Layer::Background;

            with_surfaces_surface_tree(surface, |surface, states| {
                let primary_scanout_output = states
                    .data_map
                    .get_or_insert_threadsafe(Mutex::<PrimaryScanoutOutput>::default);
                let mut primary_scanout_output = primary_scanout_output.lock().unwrap();
                let mut id = Id::from_wayland_resource(surface);

                // Background layers may be invisible normally but visible through an xray
                // background effect. Try to find it and use the xray element's id in this case.
                //
                // FIXME: this won't work if there's another layer of offscreen (e.g. window with
                // an xray background during its opening animation). But hopefully with the
                // refactor to draw background effects outside offscreens it won't be a problem.
                if is_background && !render_element_states.element_was_presented(id.clone()) {
                    // A layer may be present either in background or backdrop, never in both.
                    if xray_bg
                        .render_element_states()
                        .is_some_and(|s| s.element_was_presented(id.clone()))
                    {
                        id = xray_bg.id().clone();
                    } else if xray_bd
                        .render_element_states()
                        .is_some_and(|s| s.element_was_presented(id.clone()))
                    {
                        id = xray_bd.id().clone();
                    }
                }

                primary_scanout_output.update_from_render_element_states(
                    id,
                    output,
                    None,
                    render_element_states,
                    // Layer surfaces are shown only on one output at a time.
                    |_, _, output, _| output,
                );
            });

            // Popups never go into xray buffers.
            for (popup, _) in PopupManager::popups_for_surface(surface) {
                let surface = popup.wl_surface();
                with_surfaces_surface_tree(surface, |surface, states| {
                    update_surface_primary_scanout_output(
                        surface,
                        output,
                        states,
                        None,
                        render_element_states,
                        // Layer surfaces are shown only on one output at a time.
                        |_, _, output, _| output,
                    );
                });
            }
        }

        if let Some(surface) = &self.output_state[output].lock_surface {
            with_surface_tree_downward(
                surface.wl_surface(),
                (),
                |_, _, _| TraversalAction::DoChildren(()),
                |surface, states, _| {
                    update_surface_primary_scanout_output(
                        surface,
                        output,
                        states,
                        None,
                        render_element_states,
                        default_primary_scanout_output_compare,
                    );
                },
                |_, _, _| true,
            );
        }
    }

    pub fn send_dmabuf_feedbacks(
        &self,
        output: &Output,
        feedback: &SurfaceDmabufFeedback,
        render_element_states: &RenderElementStates,
    ) {
        let _span = tracy_client::span!("Niri::send_dmabuf_feedbacks");

        // We can unconditionally send the current output's feedback to regular and layer-shell
        // surfaces, as they can only be displayed on a single output at a time. Even if a surface
        // is currently invisible, this is the DMABUF feedback that it should know about.
        for mapped in self.layout.windows_for_output(output) {
            mapped.window.send_dmabuf_feedback(
                output,
                |_, _| Some(output.clone()),
                |surface, _| {
                    select_dmabuf_feedback(
                        surface,
                        render_element_states,
                        &feedback.render,
                        &feedback.scanout,
                    )
                },
            );
        }

        for chrome in &self.column_chromes {
            if self
                .layout
                .column_chrome_render_info(output, chrome.col_id)
                .is_none()
            {
                continue;
            }
            chrome.mapped.window.send_dmabuf_feedback(
                output,
                |_, _| Some(output.clone()),
                |surface, _| {
                    select_dmabuf_feedback(
                        surface,
                        render_element_states,
                        &feedback.render,
                        &feedback.scanout,
                    )
                },
            );
        }

        for surface in layer_map_for_output(output).layers() {
            surface.send_dmabuf_feedback(
                output,
                |_, _| Some(output.clone()),
                |surface, _| {
                    select_dmabuf_feedback(
                        surface,
                        render_element_states,
                        &feedback.render,
                        &feedback.scanout,
                    )
                },
            );
        }

        if let Some(surface) = &self.output_state[output].lock_surface {
            send_dmabuf_feedback_surface_tree(
                surface.wl_surface(),
                output,
                |_, _| Some(output.clone()),
                |surface, _| {
                    select_dmabuf_feedback(
                        surface,
                        render_element_states,
                        &feedback.render,
                        &feedback.scanout,
                    )
                },
            );
        }

        if let Some(surface) = self.dnd_icon.as_ref().map(|icon| &icon.surface) {
            send_dmabuf_feedback_surface_tree(
                surface,
                output,
                surface_primary_scanout_output,
                |surface, _| {
                    select_dmabuf_feedback(
                        surface,
                        render_element_states,
                        &feedback.render,
                        &feedback.scanout,
                    )
                },
            );
        }

        if let CursorImageStatus::Surface(surface) = &self.cursor_manager.cursor_image() {
            send_dmabuf_feedback_surface_tree(
                surface,
                output,
                surface_primary_scanout_output,
                |surface, _| {
                    select_dmabuf_feedback(
                        surface,
                        render_element_states,
                        &feedback.render,
                        &feedback.scanout,
                    )
                },
            );
        }
    }

    pub fn send_frame_callbacks(&mut self, output: &Output) {
        if !self.monitors_active {
            return;
        }

        let _span = tracy_client::span!("Niri::send_frame_callbacks");

        let state = self.output_state.get(output).unwrap();
        let sequence = state.frame_callback_sequence;

        let should_send = |surface: &WlSurface, states: &SurfaceData| {
            // Do the standard primary scanout output check. For pointer surfaces it deduplicates
            // the frame callbacks across potentially multiple outputs, and for regular windows and
            // layer-shell surfaces it avoids sending frame callbacks to invisible surfaces.
            let current_primary_output = surface_primary_scanout_output(surface, states);
            if current_primary_output.as_ref() != Some(output) {
                return None;
            }

            // Next, check the throttling status.
            let frame_throttling_state = states
                .data_map
                .get_or_insert(SurfaceFrameThrottlingState::default);
            let mut last_sent_at = frame_throttling_state.last_sent_at.borrow_mut();

            let mut send = true;

            // If we already sent a frame callback to this surface this output refresh
            // cycle, don't send one again to prevent empty-damage commit busy loops.
            if let Some((last_output, last_sequence)) = &*last_sent_at {
                if last_output == output && *last_sequence == sequence {
                    send = false;
                }
            }

            if send {
                *last_sent_at = Some((output.clone(), sequence));
                Some(output.clone())
            } else {
                None
            }
        };

        let frame_callback_time = get_monotonic_time();

        for mapped in self.layout.windows_for_output_mut(output) {
            mapped.send_frame(
                output,
                frame_callback_time,
                FRAME_CALLBACK_THROTTLE,
                should_send,
            );
        }

        for chrome in &self.column_chromes {
            if self
                .layout
                .column_chrome_render_info(output, chrome.col_id)
                .is_none()
            {
                continue;
            }
            chrome.mapped.window.send_frame(
                output,
                frame_callback_time,
                FRAME_CALLBACK_THROTTLE,
                should_send,
            );
        }

        for surface in layer_map_for_output(output).layers() {
            surface.send_frame(
                output,
                frame_callback_time,
                FRAME_CALLBACK_THROTTLE,
                should_send,
            );
        }

        if let Some(surface) = &self.output_state[output].lock_surface {
            send_frames_surface_tree(
                surface.wl_surface(),
                output,
                frame_callback_time,
                FRAME_CALLBACK_THROTTLE,
                should_send,
            );
        }

        if let Some(surface) = self.dnd_icon.as_ref().map(|icon| &icon.surface) {
            send_frames_surface_tree(
                surface,
                output,
                frame_callback_time,
                FRAME_CALLBACK_THROTTLE,
                should_send,
            );
        }

        if let CursorImageStatus::Surface(surface) = self.cursor_manager.cursor_image() {
            send_frames_surface_tree(
                surface,
                output,
                frame_callback_time,
                FRAME_CALLBACK_THROTTLE,
                should_send,
            );
        }
    }

    pub fn send_frame_callbacks_on_fallback_timer(&mut self) {
        if !self.monitors_active || self.output_state.is_empty() {
            return;
        }

        let _span = tracy_client::span!("Niri::send_frame_callbacks_on_fallback_timer");

        // Make up a bogus output; we don't care about it here anyway, just the throttling timer.
        let output = Output::new(
            String::new(),
            PhysicalProperties {
                size: Size::from((0, 0)),
                subpixel: Subpixel::Unknown,
                make: String::new(),
                model: String::new(),
                serial_number: String::new(),
            },
        );
        let output = &output;

        let frame_callback_time = get_monotonic_time();

        self.layout.with_windows_mut(|mapped, _| {
            mapped.send_frame(
                output,
                frame_callback_time,
                FRAME_CALLBACK_THROTTLE,
                |_, _| None,
            );
        });

        for (output, state) in self.output_state.iter() {
            for surface in layer_map_for_output(output).layers() {
                surface.send_frame(
                    output,
                    frame_callback_time,
                    FRAME_CALLBACK_THROTTLE,
                    |_, _| None,
                );
            }

            if let Some(surface) = &state.lock_surface {
                send_frames_surface_tree(
                    surface.wl_surface(),
                    output,
                    frame_callback_time,
                    FRAME_CALLBACK_THROTTLE,
                    |_, _| None,
                );
            }
        }

        if let Some(surface) = &self.dnd_icon.as_ref().map(|icon| &icon.surface) {
            send_frames_surface_tree(
                surface,
                output,
                frame_callback_time,
                FRAME_CALLBACK_THROTTLE,
                |_, _| None,
            );
        }

        if let CursorImageStatus::Surface(surface) = self.cursor_manager.cursor_image() {
            send_frames_surface_tree(
                surface,
                output,
                frame_callback_time,
                FRAME_CALLBACK_THROTTLE,
                |_, _| None,
            );
        }
    }

    pub fn take_presentation_feedbacks(
        &mut self,
        output: &Output,
        render_element_states: &RenderElementStates,
    ) -> OutputPresentationFeedback {
        let mut feedback = OutputPresentationFeedback::new(output);

        if let CursorImageStatus::Surface(surface) = &self.cursor_manager.cursor_image() {
            take_presentation_feedback_surface_tree(
                surface,
                &mut feedback,
                surface_primary_scanout_output,
                |surface, _| {
                    surface_presentation_feedback_flags_from_states(
                        surface,
                        None,
                        render_element_states,
                    )
                },
            );
        }

        if let Some(surface) = self.dnd_icon.as_ref().map(|icon| &icon.surface) {
            take_presentation_feedback_surface_tree(
                surface,
                &mut feedback,
                surface_primary_scanout_output,
                |surface, _| {
                    surface_presentation_feedback_flags_from_states(
                        surface,
                        None,
                        render_element_states,
                    )
                },
            );
        }

        for mapped in self.layout.windows_for_output(output) {
            mapped.window.take_presentation_feedback(
                &mut feedback,
                surface_primary_scanout_output,
                |surface, _| {
                    surface_presentation_feedback_flags_from_states(
                        surface,
                        None,
                        render_element_states,
                    )
                },
            )
        }

        for surface in layer_map_for_output(output).layers() {
            surface.take_presentation_feedback(
                &mut feedback,
                surface_primary_scanout_output,
                |surface, _| {
                    surface_presentation_feedback_flags_from_states(
                        surface,
                        None,
                        render_element_states,
                    )
                },
            );
        }

        if let Some(surface) = &self.output_state[output].lock_surface {
            take_presentation_feedback_surface_tree(
                surface.wl_surface(),
                &mut feedback,
                surface_primary_scanout_output,
                |surface, _| {
                    surface_presentation_feedback_flags_from_states(
                        surface,
                        None,
                        render_element_states,
                    )
                },
            );
        }

        feedback
    }

    pub fn render_for_screencopy_with_damage(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
    ) {
        let _span = tracy_client::span!("Niri::render_for_screencopy_with_damage");

        let mut screencopy_state = mem::take(&mut self.screencopy_state);

        screencopy_state.with_queues_mut(|queue| {
            let (damage_tracker, screencopy) = queue.split();
            if let Some(screencopy) = screencopy {
                if screencopy.output() == output {
                    let ctx = RenderCtx {
                        renderer,
                        target: RenderTarget::ScreenCapture,
                        xray: None,
                    };
                    let offset = screencopy.region_loc().upscale(-1);
                    let mut elements = Vec::new();
                    self.render(ctx, output, screencopy.overlay_cursor(), &mut |elem| {
                        let elem =
                            RelocateRenderElement::from_element(elem, offset, Relocate::Relative);
                        elements.push(elem);
                    });

                    let (damages, states) = Self::damage_screencopy_internal(
                        output,
                        &elements,
                        damage_tracker,
                        screencopy,
                    );
                    if let Some(damages) = damages {
                        // Convert from Physical coordinates back to Buffer coordinates.
                        let transform = output.current_transform();
                        let physical_size = transform.transform_size(screencopy.buffer_size());
                        let damages = damages.iter().map(|dmg| {
                            dmg.to_logical(1).to_buffer(
                                1,
                                transform.invert(),
                                &physical_size.to_logical(1),
                            )
                        });

                        screencopy.damage(damages);

                        let render_result =
                            screencopy
                                .buffer()
                                .render(renderer, damage_tracker, &elements, states);
                        match render_result {
                            Ok(sync) => {
                                queue.pop().submit_after_sync(false, sync, &self.event_loop);
                            }
                            Err(err) => {
                                // Recreate damage tracker to report full damage next check.
                                *damage_tracker =
                                    OutputDamageTracker::new((0, 0), 1.0, Transform::Normal);
                                queue.pop();
                                warn!("error rendering for screencopy: {err:?}");
                            }
                        }
                    } else {
                        trace!("no damage found, waiting till next redraw");
                    }
                };
            }
        });

        self.screencopy_state = screencopy_state;
    }

    pub fn render_for_screencopy_without_damage(
        &mut self,
        renderer: &mut GlesRenderer,
        manager: &ZwlrScreencopyManagerV1,
        screencopy: Screencopy,
    ) -> anyhow::Result<()> {
        let _span = tracy_client::span!("Niri::render_for_screencopy");

        let output = screencopy.output();
        ensure!(
            self.output_state.contains_key(output),
            "screencopy output missing"
        );

        self.update_render_elements(Some(output));

        let ctx = RenderCtx {
            renderer,
            target: RenderTarget::ScreenCapture,
            xray: None,
        };
        let offset = screencopy.region_loc().upscale(-1);
        let mut elements = Vec::new();
        self.render(ctx, output, screencopy.overlay_cursor(), &mut |elem| {
            let elem = RelocateRenderElement::from_element(elem, offset, Relocate::Relative);
            elements.push(elem);
        });

        let Some(damage_tracker) = self.screencopy_state.damage_tracker(manager) else {
            error!("screencopy queue must not be deleted as long as frames exist");
            bail!("screencopy queue missing");
        };

        let (_damages, states) =
            Self::damage_screencopy_internal(output, &elements, damage_tracker, &screencopy);
        let res = screencopy
            .buffer()
            .render(renderer, damage_tracker, &elements, states);
        let res = res.map(|sync| screencopy.submit_after_sync(false, sync, &self.event_loop));

        if res.is_err() {
            // Recreate damage tracker to report full damage next check.
            *damage_tracker = OutputDamageTracker::new((0, 0), 1.0, Transform::Normal);
        }

        res
    }

    /// Renders the elements into the frame's buffer and completes the frame.
    ///
    /// Returns `true` if it succeeded and `false` otherwise.
    #[allow(clippy::too_many_arguments)]
    fn capture_image_copy_frame(
        &self,
        renderer: &mut GlesRenderer,
        s: &mut ImageCopySession,
        damage: Vec<Rectangle<i32, BufferCoords>>,
        transform: Transform,
        buffer_size: Size<i32, BufferCoords>,
        elements: &[impl RenderElement<GlesRenderer>],
        states: RenderElementStates,
        target_presentation_time: Duration,
    ) -> bool {
        let frame = s.pending_frame.take().unwrap();
        let buffer = frame.buffer();
        let Some(capture_buffer) = image_copy_capture_impl::capture_buffer(&buffer, buffer_size)
        else {
            frame.fail(CaptureFailureReason::BufferConstraints);
            return false;
        };

        let res = capture_buffer.render(renderer, &mut s.damage_tracker, elements, states);
        match res {
            Ok(sync) => {
                image_copy_capture_impl::frame_success_after_sync(
                    frame,
                    transform,
                    damage,
                    target_presentation_time,
                    sync,
                    &self.event_loop,
                );
                true
            }
            Err(err) => {
                warn!("error rendering for image copy capture: {err:?}");
                frame.fail(CaptureFailureReason::Unknown);
                false
            }
        }
    }

    pub fn render_for_image_copy_capture(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        target_presentation_time: Duration,
    ) {
        let Some(mode) = output.current_mode() else {
            return;
        };

        let _span = tracy_client::span!("Niri::render_for_image_copy_capture");

        let size = mode.size;
        let scale: Scale<f64> = output.current_scale().fractional_scale().into();
        let transform = output.current_transform();

        // Sessions with a single output only differ by whether they capture the
        // cursor, so at most two renders are needed regardless of how many
        // clients are capturing.
        let mut cached_elements: [Option<Vec<_>>; 2] = [None, None];

        let mut sessions = mem::take(&mut self.image_copy_sessions);
        for s in &mut sessions {
            // Cheapest check first.
            if s.pending_frame.is_none() {
                continue;
            }

            let Some(s_output) = image_copy_capture_impl::source_output(&s.session.source()) else {
                continue;
            };
            if s_output != *output {
                continue;
            }

            // Recreate the damage tracker if the output changed.
            reset_damage_tracker_if_changed(&mut s.damage_tracker, size, scale, transform);

            let draw_cursor = s.session.draw_cursor();
            let cached = &mut cached_elements[usize::from(draw_cursor)];
            let elements = cached.get_or_insert_with(|| {
                let ctx = RenderCtx {
                    renderer: &mut *renderer,
                    target: RenderTarget::ScreenCapture,
                    xray: None,
                };
                let mut elements = Vec::new();
                self.render(ctx, output, draw_cursor, &mut |elem| {
                    elements.push(elem);
                });
                elements
            });

            let (damage, states) = s.damage_tracker.damage_output(1, elements).unwrap();
            let Some(damage) = damage else {
                // No damage, capture the frame later.
                continue;
            };

            // Convert from Physical coordinates back to Buffer coordinates.
            let physical_size = transform.transform_size(size);
            let damage: Vec<Rectangle<i32, BufferCoords>> = damage
                .iter()
                .map(|dmg| {
                    dmg.to_logical(1)
                        .to_buffer(1, transform.invert(), &physical_size.to_logical(1))
                })
                .collect();

            let buffer_size = Size::<i32, BufferCoords>::from((size.w, size.h));
            if !self.capture_image_copy_frame(
                renderer,
                s,
                damage,
                transform,
                buffer_size,
                elements,
                states,
                target_presentation_time,
            ) {
                // Report full damage next time.
                s.damage_tracker = OutputDamageTracker::new(size, scale, transform);
            }
        }

        if !self.image_copy_sessions.is_empty() {
            error!("session added while rendering image-copy-capture frame");
            sessions.append(&mut self.image_copy_sessions);
        }
        self.image_copy_sessions = sessions;
    }

    pub fn render_windows_for_image_copy_capture(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        target_presentation_time: Duration,
    ) {
        let _span = tracy_client::span!("Niri::render_windows_for_image_copy_capture");

        let scale: Scale<f64> = output.current_scale().fractional_scale().into();

        let mut sessions = mem::take(&mut self.image_copy_sessions);
        for s in &mut sessions {
            if s.pending_frame.is_none() {
                continue;
            }

            let source = s.session.source();
            let Some(id) = image_copy_capture_impl::source_mapped_id(&source) else {
                continue;
            };
            let Some((mapped, Some(win_output))) = self.find_mapped_output_by_id(id) else {
                continue;
            };
            if *win_output != *output {
                continue;
            }

            let bbox = mapped.capture_bbox(scale);
            let size = bbox.size;
            let buffer_size = Size::<_, BufferCoords>::from((size.w, size.h));

            // Recreate the damage tracker if the buffer size or output scale changed.
            reset_damage_tracker_if_changed(&mut s.damage_tracker, size, scale, Transform::Normal);

            let mut elements = Vec::new();
            if s.session.draw_cursor() && self.pointer_visibility.is_visible() {
                // We ignore pointer_pos, but we're drawing in output coordinates, so it's fine.
                if let Some((_, win_pos)) = self.pointer_pos_for_window_cast(mapped) {
                    let buf_pos = win_pos + bbox.loc.to_f64().to_logical(scale);
                    let pos = buf_pos.to_physical_precise_round(scale).upscale(-1);
                    self.render_pointer(renderer, output, &mut |elem| {
                        elements.push(WindowCaptureRenderElement::Pointer(
                            RelocateRenderElement::from_element(elem, pos, Relocate::Relative),
                        ));
                    });
                }
            }

            let ctx = RenderCtx {
                renderer,
                // Consistent with outputs and wlr-screencopy.
                target: RenderTarget::ScreenCapture,
                xray: None,
            };
            mapped.render_for_screen_cast(ctx, scale, &mut |elem| {
                elements.push(WindowCaptureRenderElement::Window(elem));
            });

            let (damage, states) = s.damage_tracker.damage_output(1, &elements).unwrap();
            let Some(damage) = damage else {
                // No damage, capture the frame later.
                continue;
            };

            let damage: Vec<Rectangle<i32, BufferCoords>> = damage
                .iter()
                .map(|dmg| {
                    Rectangle::new(
                        (dmg.loc.x, dmg.loc.y).into(),
                        (dmg.size.w, dmg.size.h).into(),
                    )
                })
                .collect();

            if !self.capture_image_copy_frame(
                renderer,
                s,
                damage,
                Transform::Normal,
                buffer_size,
                &elements,
                states,
                target_presentation_time,
            ) {
                // Report full damage next time.
                s.damage_tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
            }
        }

        // This shouldn't be possible since sessions are only added from the
        // ImageCopyCaptureHandler callbacks, which run in dispatch_clients()
        // (i.e., not in here), but append just in case it ever changes...
        if !self.image_copy_sessions.is_empty() {
            error!("session added while rendering image-copy-capture frame");
            sessions.append(&mut self.image_copy_sessions);
        }
        self.image_copy_sessions = sessions;
    }

    pub fn render_for_image_copy_cursor_capture(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        target_presentation_time: Duration,
    ) {
        let _span = tracy_client::span!("Niri::render_for_image_copy_cursor_capture");

        let scale: Scale<f64> = output.current_scale().fractional_scale().into();

        // The cursor render is the same for all sessions on the output.
        let mut cached_cursor = None;

        let mut sessions = mem::take(&mut self.image_copy_cursor_sessions);
        for s in &mut sessions {
            if s.pending_frame.is_none() {
                continue;
            }

            let Some(s_output) =
                image_copy_capture_impl::source_session_output(self, &s.session.source())
            else {
                continue;
            };
            if s_output != *output {
                continue;
            }

            let (elements, geometry) = cached_cursor
                .get_or_insert_with(|| self.render_cursor_for_capture(renderer, output));

            let size_changed = s
                .session
                .current_constraints()
                .is_none_or(|c| (c.size.w, c.size.h) != (geometry.size.w, geometry.size.h));
            if size_changed {
                // Cannot capture a frame for outdated constraints, so fail it
                // before sending the new constraints (otherwise clients which
                // re-negotiate on failure may miss the new `done`).
                if let Some(frame) = s.pending_frame.take() {
                    frame.fail(CaptureFailureReason::BufferConstraints);
                }
                let constraints =
                    image_copy_capture_impl::cursor_capture_constraints(geometry.size);
                s.session.update_constraints(constraints);
                continue;
            }
            // Buffer -> Physical
            let size = Size::<i32, Physical>::new(geometry.size.w, geometry.size.h);

            // Recreate the damage tracker if the cursor buffer size or output scale changed.
            reset_damage_tracker_if_changed(&mut s.damage_tracker, size, scale, Transform::Normal);

            let (damage, states) = s.damage_tracker.damage_output(1, elements).unwrap();
            if damage.is_none() {
                // No change, capture the frame later.
                //
                // FIXME: also check if the cursor hotspot changed (which could happen without
                // damage) and redraw the cursor in this case too. This needs exposing
                // CursorSessionRef::hotspot() from Smithay.
                continue;
            }

            let frame = s.pending_frame.take().unwrap();
            let buffer = frame.buffer();
            let capture_buffer = image_copy_capture_impl::capture_buffer(&buffer, geometry.size);
            if !matches!(capture_buffer, Some(CaptureBuffer::Shm(_))) {
                frame.fail(CaptureFailureReason::BufferConstraints);
                // Report full damage next time.
                s.damage_tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
                continue;
            }

            let res = render_to_shm(renderer, &mut s.damage_tracker, &buffer, elements, states);
            match res {
                Ok(()) => {
                    s.session
                        .set_cursor_hotspot((geometry.hotspot.x, geometry.hotspot.y));

                    let full_damage = vec![Rectangle::from_size(geometry.size)];
                    frame.success(Transform::Normal, full_damage, target_presentation_time);
                }
                Err(err) => {
                    warn!("error rendering for cursor capture: {err:?}");
                    frame.fail(CaptureFailureReason::Unknown);
                    // Report full damage next time.
                    s.damage_tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
                }
            }
        }

        // This shouldn't be possible since sessions are only added from the
        // ImageCopyCaptureHandler callbacks, which run in dispatch_clients()
        // (i.e., not in here), but append just in case it ever changes...
        if !self.image_copy_cursor_sessions.is_empty() {
            error!("session added while rendering image-copy-capture frame");
            sessions.append(&mut self.image_copy_cursor_sessions);
        }
        self.image_copy_cursor_sessions = sessions;
    }

    pub fn render_cursor_for_capture(
        &self,
        renderer: &mut GlesRenderer,
        output: &Output,
    ) -> (
        Vec<RelocateRenderElement<PointerRenderElements<GlesRenderer>>>,
        CursorCaptureGeometry,
    ) {
        let output_scale = output.current_scale();
        let scale = Scale::from(output_scale.fractional_scale());

        let mut elements = Vec::new();
        self.render_pointer(renderer, output, &mut |elem| elements.push(elem));

        // We need the elements at (0, 0) for damage tracking.
        let geo = encompassing_geo(scale, elements.iter());
        let off = geo.loc.upscale(-1);

        let elements = elements
            .into_iter()
            .map(|elem| RelocateRenderElement::from_element(elem, off, Relocate::Relative))
            .collect();

        let output_loc = self.global_space.output_geometry(output).unwrap().loc;
        let pointer_loc = self
            .tablet_cursor_location
            .unwrap_or_else(|| self.seat.get_pointer().unwrap().current_location());
        let hotspot =
            (pointer_loc - output_loc.to_f64()).to_physical_precise_round(scale) - geo.loc;

        // Physical -> Buffer
        let mut size = Size::new(geo.size.w, geo.size.h);
        let hotspot = Point::new(hotspot.x, hotspot.y);

        // Fall back to the nominal cursor size when the cursor is currently hidden or has no
        // buffer, so that the session always has valid constraints.
        if size.is_empty() {
            let int_scale = output_scale.integer_scale();
            let fallback = i32::from(self.config.borrow().cursor.xcursor_size) * int_scale;
            size = Size::from((fallback, fallback));
        }

        let geometry = CursorCaptureGeometry { size, hotspot };
        (elements, geometry)
    }

    /// Sends cursor position, hotspot and size to cursor sessions independently
    /// of the cursor image.
    pub fn refresh_image_copy_cursor_sessions(&mut self) {
        if self.image_copy_cursor_sessions.is_empty() {
            return;
        }

        let _span = tracy_client::span!("Niri::refresh_image_copy_cursor_sessions");

        let pointer_pos = self
            .tablet_cursor_location
            .unwrap_or_else(|| self.seat.get_pointer().unwrap().current_location());

        let mut sessions = mem::take(&mut self.image_copy_cursor_sessions);
        for s in &mut sessions {
            let source = s.session.source();

            let (mapped, output) =
                if let Some(id) = image_copy_capture_impl::source_mapped_id(&source) {
                    let Some((mapped, Some(output))) = self.find_mapped_output_by_id(id) else {
                        s.session.set_cursor_pos(None);
                        continue;
                    };
                    (Some(mapped), output.clone())
                } else {
                    let Some(output) = image_copy_capture_impl::source_output(&source) else {
                        s.session.set_cursor_pos(None);
                        continue;
                    };
                    (None, output)
                };

            let Some(output_geo) = self.global_space.output_geometry(&output) else {
                s.session.set_cursor_pos(None);
                continue;
            };

            let scale = Scale::from(output.current_scale().fractional_scale());

            let pos = if !self.pointer_visibility.is_visible() {
                None
            } else if let Some(mapped) = mapped {
                // For window casts, we intentionally use the same logic as in PipeWire: the window
                // must have pointer focus to show the pointer. The reasoning is to prevent
                // accidental leaking of pointer position when not interacting with the window.
                //
                // While this may seem to contradict the protocol wording, I'd argue one of the
                // readings does allow it.
                //
                // > The cursor enters the captured area when the cursor image
                // > intersects with the captured area.
                //
                // For windows, the captured area is the window itself, not a cut-out of the output.
                // Therefore, we consider the pointer to not intersect the "captured area" when the
                // window doesn't have pointer focus. (Otherwise the pointer would need to be
                // displayed even when it's over a different window completely covering the casted
                // one.)
                self.pointer_pos_for_window_cast(mapped)
                    .map(|(pointer_pos, win_pos)| {
                        let bbox = mapped.capture_bbox(scale);
                        let buf_pos = win_pos + bbox.loc.to_f64().to_logical(scale);
                        let ipos = (pointer_pos - output_geo.loc.to_f64() - buf_pos)
                            .to_physical_precise_round(scale);
                        Point::from((ipos.x, ipos.y))
                    })
            } else {
                // Cursors are considered to have entered if any part of the image
                // intersects the output, not just the hotspot, so the position may
                // be negative or past the edge.
                //
                // The imagecopy protocol specifies this interpretation
                // specifically, even though it differs from wl_pointer.enter,
                // including the coordinates being outside the output bounds. This
                // is also how wlroots implements it.
                //
                // This intentionally differs from how PipeWire casts work since PW
                // requires the pointer to be within the output bounds, but this
                // isn't relevant (or wanted) for the imagecopy protocol.
                self.outputs_overlapping_pointer.contains(&output).then(|| {
                    // Unlike frame damage, the position is in transformed buffer coordinates,
                    // i.e. the displayed orientation, so the output transform is not undone here.
                    // This matches wlroots.
                    let pos: Point<i32, Physical> =
                        (pointer_pos - output_geo.loc.to_f64()).to_physical_precise_round(scale);

                    Point::from((pos.x, pos.y))
                })
            };
            s.session.set_cursor_pos(pos);
        }
        // This shouldn't be possible since sessions are only added from the
        // ImageCopyCaptureHandler callbacks, which run in dispatch_clients()
        // (i.e., not in here), but append just in case it ever changes...
        if !self.image_copy_cursor_sessions.is_empty() {
            error!("session added while rendering image-copy-capture frame");
            sessions.append(&mut self.image_copy_cursor_sessions);
        }
        self.image_copy_cursor_sessions = sessions;
    }

    fn damage_screencopy_internal<'a>(
        output: &Output,
        elements: &[impl Element],
        damage_tracker: &'a mut OutputDamageTracker,
        screencopy: &Screencopy,
    ) -> (
        Option<&'a Vec<Rectangle<i32, Physical>>>,
        RenderElementStates,
    ) {
        let size = screencopy.buffer_size();
        let scale: Scale<f64> = output.current_scale().fractional_scale().into();
        let transform = output.current_transform();

        reset_damage_tracker_if_changed(damage_tracker, size, scale, transform);

        // Just checked damage tracker has static mode
        damage_tracker.damage_output(1, elements).unwrap()
    }

    pub fn refresh_mapped_cast_window_rules(&mut self) {
        // O(N^2) but should be fine since there aren't many casts usually.
        self.layout.with_windows_mut(|mapped, _| {
            let id = mapped.id();

            let mut value = false;
            // Same as for IPC, one-shot screenshots aren't casts.
            for session in self.image_copy_sessions.iter().filter(|s| s.is_cast()) {
                let source = session.session.source();
                if image_copy_capture_impl::source_mapped_id(&source) == Some(id) {
                    value = true;
                    break;
                }
            }

            #[cfg(feature = "xdp-gnome-screencast")]
            if !value {
                let id = CastTarget::Window { id: id.get() };
                // Find regardless of cast.is_active.
                value = self.casting.casts.iter().any(|cast| cast.target == id);
            }

            mapped.set_is_window_cast_target(value);
        });
    }

    #[cfg(not(feature = "xdp-gnome-screencast"))]
    pub fn stop_casts_for_target(&mut self, _target: CastTarget) {}

    #[cfg(not(feature = "xdp-gnome-screencast"))]
    pub fn stop_cast(&mut self, _session_id: crate::utils::CastSessionId) {}

}
