use std::io::{BufRead as _, ErrorKind, Read as _};
use std::iter::Peekable;
use std::path::Path;
use std::{env, fs, slice};

use anyhow::{anyhow, bail, Context};
use sauce_compositor_config::OutputName;
use sauce_compositor_ipc::socket::Socket;
use sauce_compositor_ipc::{
    Action, BindAction, BindSpec, Cast, CastKind, CastTarget, CompositorState, Event,
    KeyboardLayouts, LayerRule, LogicalOutput, Mode, OriginRect, Output, OutputConfigChanged,
    Overview, Request, Response, StatePatch, Transform, Window, WindowLayout, WindowRule,
};
use serde_json::json;

use crate::cli::{LuminanceProbeCmd, Msg, ShaderCmd};
use crate::utils::version;

pub fn handle_msg(mut msg: Msg, json: bool, print_request: bool) -> anyhow::Result<()> {
    // For actions taking paths, prepend the niri CLI's working directory.
    if let Msg::Action {
        action:
            Action::Screenshot { path, .. }
            | Action::ScreenshotScreen { path, .. }
            | Action::ScreenshotWindow { path, .. },
    } = &mut msg
    {
        if let Some(path) = path {
            ensure_absolute_path(path).context("error making the path absolute")?;
        }
    }

    let request = match &msg {
        Msg::GetState => Request::GetState,
        Msg::Patch {
            json_patch,
            ephemeral,
        } => {
            let raw = if json_patch == "-" {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .context("error reading patch JSON from stdin")?;
                buf
            } else {
                json_patch.clone()
            };
            let mut patch: StatePatch =
                serde_json::from_str(&raw).context("error parsing StatePatch JSON")?;
            if *ephemeral {
                patch.ephemeral = true;
            }
            Request::PatchState { patch }
        }
        Msg::Apply { json_or_file } => {
            let raw = if Path::new(json_or_file).is_file() {
                fs::read_to_string(json_or_file)
                    .with_context(|| format!("error reading state file {json_or_file}"))?
            } else {
                json_or_file.clone()
            };
            let state: CompositorState =
                serde_json::from_str(&raw).context("error parsing CompositorState JSON")?;
            Request::ApplyState { state }
        }
        Msg::Save => Request::SaveState,
        Msg::Revert => Request::RevertState,
        Msg::Bind {
            key,
            remove,
            emit,
            spawn_sh,
            action_json,
        } => {
            if *remove {
                Request::RemoveBind { key: key.clone() }
            } else {
                let action = if let Some(topic) = emit {
                    BindAction::Emit(topic.clone())
                } else if let Some(cmd) = spawn_sh {
                    BindAction::SpawnSh(cmd.clone())
                } else if let Some(raw) = action_json {
                    serde_json::from_str(raw).context("error parsing BindAction JSON")?
                } else {
                    bail!("specify one of --emit, --spawn-sh, --action-json, or --remove");
                };
                Request::AddBind(BindSpec::new(key.clone(), action))
            }
        }
        Msg::Rule { window, layer } => {
            if let Some(raw) = window {
                let rule: WindowRule =
                    serde_json::from_str(raw).context("error parsing WindowRule JSON")?;
                Request::AddWindowRule(rule)
            } else if let Some(raw) = layer {
                let rule: LayerRule =
                    serde_json::from_str(raw).context("error parsing LayerRule JSON")?;
                Request::AddLayerRule(rule)
            } else {
                bail!("specify either --window <json> or --layer <json>");
            }
        }
        Msg::SetWorkspaceLayout { mode, reference } => {
            Request::Action(Action::SetWorkspaceLayout {
                mode: *mode,
                reference: reference.clone(),
            })
        }
        Msg::CycleWorkspaceLayout { reference } => Request::Action(Action::CycleWorkspaceLayout {
            reference: reference.clone(),
        }),
        Msg::ToggleScratchpad { name } => {
            Request::Action(Action::ToggleScratchpad { name: name.clone() })
        }
        Msg::ListScratchpads => Request::ListScratchpads,
        Msg::SetGamingMode { mode } => {
            let enabled = match mode.to_ascii_lowercase().as_str() {
                "on" | "true" | "1" => Some(true),
                "off" | "false" | "0" => Some(false),
                "auto" => None,
                other => bail!("invalid gaming mode '{other}' (expected on, off, or auto)"),
            };
            Request::Action(Action::SetGamingMode { enabled })
        }
        Msg::GamingMode => Request::GamingModeState,
        Msg::ToggleDwt => Request::Action(Action::ToggleDwt {}),
        Msg::SetDwt { enabled } => Request::Action(Action::SetDwt { enabled: *enabled }),
        Msg::Shader { cmd } => match cmd {
            ShaderCmd::Set {
                slot,
                file,
                source,
                uniforms,
                disabled,
            } => {
                let mut uniform_map = std::collections::BTreeMap::new();
                for kv in uniforms {
                    let Some((k, v)) = kv.split_once('=') else {
                        bail!("invalid --uniform '{kv}': expected name=value");
                    };
                    let val: sauce_compositor_ipc::UniformValue =
                        v.parse().map_err(|e: String| anyhow!(e))?;
                    uniform_map.insert(k.trim().to_owned(), val);
                }
                let path = match file {
                    Some(p) => {
                        let abs = if p.is_absolute() {
                            p.clone()
                        } else {
                            env::current_dir()?.join(p)
                        };
                        Some(abs.display().to_string())
                    }
                    None => None,
                };
                if path.is_none() && source.is_none() {
                    bail!("specify either --file <path> or --source <glsl>");
                }
                Request::SetShader {
                    slot: *slot,
                    spec: sauce_compositor_ipc::ShaderProgramSpec {
                        source: source.clone(),
                        path,
                        pad: 0.0,
                        enabled: !*disabled,
                        uniforms: uniform_map,
                    },
                }
            }
            ShaderCmd::Clear { slot } => Request::ClearShader { slot: *slot },
            ShaderCmd::List => Request::ListShaders,
        },
        Msg::LuminanceProbe { cmd } => match cmd {
            LuminanceProbeCmd::Register { id, rect } => Request::RegisterLuminanceProbe {
                id: id.clone(),
                rect: *rect,
            },
            LuminanceProbeCmd::Unregister { id } => {
                Request::UnregisterLuminanceProbe { id: id.clone() }
            }
        },
        Msg::Version => Request::Version,
        Msg::Outputs => Request::Outputs,
        Msg::FocusedWindow => Request::FocusedWindow,
        Msg::FocusedOutput => Request::FocusedOutput,
        Msg::PickWindow => Request::PickWindow,
        Msg::PickColor => Request::PickColor,
        Msg::Action { action } => Request::Action(action.clone()),
        Msg::Output { output, action } => Request::Output {
            output: output.clone(),
            action: action.clone(),
        },
        Msg::Workspaces => Request::Workspaces,
        Msg::Windows => Request::Windows,
        Msg::Layers => Request::Layers,
        Msg::KeyboardLayouts => Request::KeyboardLayouts,
        Msg::Subscribe => Request::EventStream,
        Msg::RequestError => Request::ReturnError,
        Msg::OverviewState => Request::OverviewState,
        Msg::Casts => Request::Casts,
        Msg::RegisterLaunchOrigin {
            token,
            app_id,
            output,
            x,
            y,
            width,
            height,
            ttl_ms,
        } => Request::RegisterLaunchOrigin {
            token: token.clone(),
            app_id: app_id.clone(),
            output: output.clone(),
            rect: OriginRect {
                x: *x,
                y: *y,
                width: *width,
                height: *height,
            },
            ttl_ms: *ttl_ms,
        },
        Msg::SetAppOrigin {
            app_id,
            output,
            x,
            y,
            width,
            height,
        } => Request::SetAppOrigin {
            app_id: app_id.clone(),
            output: output.clone(),
            rect: OriginRect {
                x: *x,
                y: *y,
                width: *width,
                height: *height,
            },
        },
        Msg::ClearAppOrigin { app_id, output } => Request::ClearAppOrigin {
            app_id: app_id.clone(),
            output: output.clone(),
        },
        Msg::RawRequest => {
            let mut buf = Vec::new();
            let mut stdin = std::io::stdin().lock();
            stdin
                .read_until(b'\n', &mut buf)
                .context("error reading from stdin")?;
            serde_json::from_slice(&buf).context("error parsing request JSON from stdin")?
        }
    };

    if print_request {
        let json_str =
            serde_json::to_string(&request).context("error formatting request as JSON")?;
        println!("{json_str}");
        return Ok(());
    }

    let is_event_stream = matches!(request, Request::EventStream);
    let mut socket = Socket::connect().context("error connecting to the niri socket")?;

    let result = socket.send(request);

    // For errors that can be caused by a version mismatch between the running niri instance and
    // the niri msg CLI, we will try to fetch and compare the versions.
    let check_compositor_version = match &result {
        Err(err) => {
            // Response JSON parsing errors.
            matches!(
                err.kind(),
                ErrorKind::InvalidData | ErrorKind::UnexpectedEof
            )
        }
        // Error returned from niri.
        Ok(Err(_)) => true,
        _ => false,
    };

    let compositor_version = if check_compositor_version && !matches!(msg, Msg::Version) {
        // Reconnect to support older niri versions with one request per connection.
        Socket::connect()
            .and_then(|mut socket| socket.send(Request::Version))
            .ok()
    } else {
        None
    };

    // Default SIGPIPE so that our prints don't panic on stdout closing.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    // Check for CLI-server version mismatch to add helpful context.
    match compositor_version {
        Some(Ok(Response::Version(compositor_version))) => {
            let cli_version = version();
            if cli_version != compositor_version {
                eprintln!("Running niri compositor has a different version from the niri CLI:");
                eprintln!("Compositor version: {compositor_version}");
                eprintln!("CLI version:        {cli_version}");
                eprintln!("Did you forget to restart niri after an update?");
                eprintln!();
            }
        }
        Some(_) => {
            eprintln!("Unable to get the running niri compositor version.");
            eprintln!("Did you forget to restart niri after an update?");
            eprintln!();
        }
        None => {
            // Communication error, or the original request was already a version request, or the
            // original request had succeeded. Don't add irrelevant context.
        }
    }

    let reply = result.context("error communicating with niri")?;
    let response = reply.map_err(|err_msg| anyhow!(err_msg).context("niri returned an error"))?;

    match msg {
        Msg::RequestError => {
            bail!("unexpected response: expected an error, got {response:?}");
        }
        Msg::Version => {
            let Response::Version(compositor_version) = response else {
                bail!("unexpected response: expected Version, got {response:?}");
            };

            let cli_version = version();

            if json {
                println!(
                    "{}",
                    json!({
                        "compositor": compositor_version,
                        "cli": cli_version,
                    })
                );
                return Ok(());
            }

            if cli_version != compositor_version {
                eprintln!("Running niri compositor has a different version from the niri CLI.");
                eprintln!("Did you forget to restart niri after an update?");
                eprintln!();
            }

            println!("Compositor version: {compositor_version}");
            println!("CLI version:        {cli_version}");
        }
        Msg::Outputs => {
            let Response::Outputs(outputs) = response else {
                bail!("unexpected response: expected Outputs, got {response:?}");
            };

            if json {
                let output =
                    serde_json::to_string(&outputs).context("error formatting response")?;
                println!("{output}");
                return Ok(());
            }

            let mut outputs = outputs
                .into_values()
                .map(|out| (OutputName::from_ipc_output(&out), out))
                .collect::<Vec<_>>();
            outputs.sort_unstable_by(|a, b| a.0.compare(&b.0));

            for (_name, output) in outputs.into_iter() {
                print_output(output)?;
                println!();
            }
        }
        Msg::FocusedWindow => {
            let Response::FocusedWindow(window) = response else {
                bail!("unexpected response: expected FocusedWindow, got {response:?}");
            };

            if json {
                let window = serde_json::to_string(&window).context("error formatting response")?;
                println!("{window}");
                return Ok(());
            }

            if let Some(window) = window {
                print_window(&window);
            } else {
                println!("No window is focused.");
            }
        }
        Msg::Windows => {
            let Response::Windows(mut windows) = response else {
                bail!("unexpected response: expected Windows, got {response:?}");
            };

            if json {
                let windows =
                    serde_json::to_string(&windows).context("error formatting response")?;
                println!("{windows}");
                return Ok(());
            }

            windows.sort_unstable_by_key(|a| a.id);

            for window in windows {
                print_window(&window);
                println!();
            }
        }
        Msg::Layers => {
            let Response::Layers(mut layers) = response else {
                bail!("unexpected response: expected Layers, got {response:?}");
            };

            if json {
                let layers = serde_json::to_string(&layers).context("error formatting response")?;
                println!("{layers}");
                return Ok(());
            }

            layers.sort_by(|a, b| {
                Ord::cmp(&a.output, &b.output)
                    .then_with(|| Ord::cmp(&a.layer, &b.layer))
                    .then_with(|| Ord::cmp(&a.namespace, &b.namespace))
            });
            let mut iter = layers.iter().peekable();

            let print = |surface: &sauce_compositor_ipc::LayerSurface| {
                println!("    Surface:");
                println!("      Namespace: \"{}\"", surface.namespace);

                let interactivity = match surface.keyboard_interactivity {
                    sauce_compositor_ipc::LayerSurfaceKeyboardInteractivity::None => "none",
                    sauce_compositor_ipc::LayerSurfaceKeyboardInteractivity::Exclusive => "exclusive",
                    sauce_compositor_ipc::LayerSurfaceKeyboardInteractivity::OnDemand => "on-demand",
                };
                println!("      Keyboard interactivity: {interactivity}");
            };

            let print_layer = |iter: &mut Peekable<slice::Iter<sauce_compositor_ipc::LayerSurface>>,
                               output: &str,
                               layer| {
                let mut empty = true;
                while let Some(surface) = iter.next_if(|s| s.output == output && s.layer == layer) {
                    empty = false;
                    println!();
                    print(surface);
                }
                if empty {
                    println!(" (empty)\n");
                } else {
                    println!();
                }
            };

            while let Some(surface) = iter.peek() {
                let output = &surface.output;
                println!("Output \"{output}\":");

                print!("  Background layer:");
                print_layer(&mut iter, output, sauce_compositor_ipc::Layer::Background);

                print!("  Bottom layer:");
                print_layer(&mut iter, output, sauce_compositor_ipc::Layer::Bottom);

                print!("  Top layer:");
                print_layer(&mut iter, output, sauce_compositor_ipc::Layer::Top);

                print!("  Overlay layer:");
                print_layer(&mut iter, output, sauce_compositor_ipc::Layer::Overlay);
            }
        }
        Msg::FocusedOutput => {
            let Response::FocusedOutput(output) = response else {
                bail!("unexpected response: expected FocusedOutput, got {response:?}");
            };

            if json {
                let output = serde_json::to_string(&output).context("error formatting response")?;
                println!("{output}");
                return Ok(());
            }

            if let Some(output) = output {
                print_output(output)?;
            } else {
                println!("No output is focused.");
            }
        }
        Msg::PickWindow => {
            let Response::PickedWindow(window) = response else {
                bail!("unexpected response: expected PickedWindow, got {response:?}");
            };

            if json {
                let window = serde_json::to_string(&window).context("error formatting response")?;
                println!("{window}");
                return Ok(());
            }

            if let Some(window) = window {
                print_window(&window);
            } else {
                println!("No window selected.");
            }
        }
        Msg::PickColor => {
            let Response::PickedColor(color) = response else {
                bail!("unexpected response: expected PickedColor, got {response:?}");
            };

            if json {
                let color = serde_json::to_string(&color).context("error formatting response")?;
                println!("{color}");
                return Ok(());
            }

            if let Some(color) = color {
                let [r, g, b] = color.rgb.map(|v| (v.clamp(0., 1.) * 255.).round() as u8);

                println!("Picked color: rgb({r}, {g}, {b})",);
                println!("Hex: #{r:02x}{g:02x}{b:02x}");
            } else {
                println!("No color was picked.");
            }
        }
        Msg::Action { .. } => {
            let Response::Handled = response else {
                bail!("unexpected response: expected Handled, got {response:?}");
            };
        }
        Msg::Output { output, .. } => {
            let Response::OutputConfigChanged(response) = response else {
                bail!("unexpected response: expected OutputConfigChanged, got {response:?}");
            };

            if json {
                let response =
                    serde_json::to_string(&response).context("error formatting response")?;
                println!("{response}");
                return Ok(());
            }

            if response == OutputConfigChanged::OutputWasMissing {
                println!("Output \"{output}\" is not connected.");
                println!("The change will apply when it is connected.");
            }
        }
        Msg::Workspaces => {
            let Response::Workspaces(mut response) = response else {
                bail!("unexpected response: expected Workspaces, got {response:?}");
            };

            if json {
                let response =
                    serde_json::to_string(&response).context("error formatting response")?;
                println!("{response}");
                return Ok(());
            }

            if response.is_empty() {
                println!("No workspaces.");
                return Ok(());
            }

            response.sort_by_key(|ws| ws.idx);
            response.sort_by(|a, b| a.output.cmp(&b.output));

            let mut current_output = if let Some(output) = response[0].output.as_deref() {
                println!("Output \"{output}\":");
                Some(output)
            } else {
                println!("No output:");
                None
            };

            for ws in &response {
                if ws.output.as_deref() != current_output {
                    let output = ws.output.as_deref().context(
                        "invalid response: workspace with no output \
                         following a workspace with an output",
                    )?;
                    current_output = Some(output);
                    println!("\nOutput \"{output}\":");
                }

                let is_active = if ws.is_active { " * " } else { "   " };
                let idx = ws.idx;
                let name = if let Some(name) = ws.name.as_deref() {
                    format!(" \"{name}\"")
                } else {
                    String::new()
                };
                println!("{is_active}{idx}{name}");
            }
        }
        Msg::KeyboardLayouts => {
            let Response::KeyboardLayouts(response) = response else {
                bail!("unexpected response: expected KeyboardLayouts, got {response:?}");
            };

            if json {
                let response =
                    serde_json::to_string(&response).context("error formatting response")?;
                println!("{response}");
                return Ok(());
            }

            let KeyboardLayouts { names, current_idx } = response;
            let current_idx = usize::from(current_idx);

            println!("Keyboard layouts:");
            for (idx, name) in names.iter().enumerate() {
                let is_active = if idx == current_idx { " * " } else { "   " };
                println!("{is_active}{idx} {name}");
            }
        }
        Msg::GetState => {
            let Response::State(state) = response else {
                bail!("unexpected response: expected State, got {response:?}");
            };
            let formatted = if json {
                serde_json::to_string(&state).context("error formatting state")?
            } else {
                serde_json::to_string_pretty(&state).context("error formatting state")?
            };
            println!("{formatted}");
        }
        Msg::Patch { .. }
        | Msg::Apply { .. }
        | Msg::Revert
        | Msg::Bind { .. }
        | Msg::Rule { .. }
        | Msg::SetWorkspaceLayout { .. }
        | Msg::CycleWorkspaceLayout { .. }
        | Msg::ToggleScratchpad { .. }
        | Msg::SetGamingMode { .. }
        | Msg::ToggleDwt
        | Msg::SetDwt { .. }
        | Msg::LuminanceProbe { .. }
        | Msg::Shader {
            cmd: ShaderCmd::Set { .. } | ShaderCmd::Clear { .. },
        }
        | Msg::RegisterLaunchOrigin { .. }
        | Msg::SetAppOrigin { .. }
        | Msg::ClearAppOrigin { .. } => {
            let Response::Handled = response else {
                bail!("unexpected response: expected Handled, got {response:?}");
            };
            if json {
                println!("{}", json!({"ok": true}));
            }
        }
        Msg::ListScratchpads => {
            let Response::Scratchpads(list) = response else {
                bail!("unexpected response: expected Scratchpads, got {response:?}");
            };
            if json {
                println!("{}", serde_json::to_string(&list)?);
            } else {
                for sp in list {
                    println!(
                        "{}: visible={} window_id={:?} edge={:?}",
                        sp.name, sp.visible, sp.window_id, sp.edge
                    );
                }
            }
        }
        Msg::Shader {
            cmd: ShaderCmd::List,
        } => {
            let Response::Shaders(list) = response else {
                bail!("unexpected response: expected Shaders, got {response:?}");
            };
            if json {
                println!("{}", serde_json::to_string(&list)?);
            } else {
                for s in list {
                    println!(
                        "{}: enabled={} rev={} uniforms={} path={:?}",
                        s.slot, s.enabled, s.revision, s.uniform_count, s.path
                    );
                }
            }
        }
        Msg::GamingMode => {
            let Response::GamingMode {
                active,
                window_id,
                manual_override,
            } = response
            else {
                bail!("unexpected response: expected GamingMode, got {response:?}");
            };
            if json {
                println!(
                    "{}",
                    json!({
                        "active": active,
                        "window_id": window_id,
                        "manual_override": manual_override,
                    })
                );
            } else {
                println!(
                    "Gaming mode: active={active} window_id={window_id:?} override={manual_override:?}"
                );
            }
        }
        Msg::Save => {
            let Response::StateSaved { path } = response else {
                bail!("unexpected response: expected StateSaved, got {response:?}");
            };
            if json {
                println!("{}", json!({"saved": path}));
            } else {
                println!("Saved state to {path}");
            }
        }
        Msg::Subscribe => {
            let Response::Handled = response else {
                bail!("unexpected response: expected Handled, got {response:?}");
            };

            let mut read_event = socket.read_events();
            loop {
                let event = read_event().context("error reading event from sauce-compositor")?;

                // `subscribe` always emits NDJSON when `--json` is passed, or pretty lines otherwise.
                if json {
                    let event = serde_json::to_string(&event).context("error formatting event")?;
                    println!("{event}");
                    continue;
                }

                match event {
                    Event::WorkspacesChanged { workspaces } => {
                        println!("Workspaces changed: {workspaces:?}");
                    }
                    Event::WorkspaceUrgencyChanged { id, urgent } => {
                        println!("Workspace {id}: urgency changed to {urgent}");
                    }
                    Event::WorkspaceActivated { id, focused } => {
                        let word = if focused { "focused" } else { "activated" };
                        println!("Workspace {word}: {id}");
                    }
                    Event::WorkspaceActiveWindowChanged {
                        workspace_id,
                        active_window_id,
                    } => {
                        println!(
                            "Workspace {workspace_id}: \
                             active window changed to {active_window_id:?}"
                        );
                    }
                    Event::WindowsChanged { windows } => {
                        println!("Windows changed: {windows:?}");
                    }
                    Event::WindowOpenedOrChanged { window } => {
                        println!("Window opened or changed: {window:?}");
                    }
                    Event::WindowClosed { id } => {
                        println!("Window closed: {id}");
                    }
                    Event::WindowFocusChanged { id } => {
                        println!("Window focus changed: {id:?}");
                    }
                    Event::WindowFocusTimestampChanged {
                        id,
                        focus_timestamp,
                    } => {
                        println!("Window {id}: focus timestamp changed to {focus_timestamp:?}");
                    }
                    Event::WindowUrgencyChanged { id, urgent } => {
                        println!("Window {id}: urgency changed to {urgent}");
                    }
                    Event::WindowLayoutsChanged { changes } => {
                        println!("Window layouts changed: {changes:?}");
                    }
                    Event::KeyboardLayoutsChanged { keyboard_layouts } => {
                        println!("Keyboard layouts changed: {keyboard_layouts:?}");
                    }
                    Event::KeyboardLayoutSwitched { idx } => {
                        println!("Keyboard layout switched: {idx}");
                    }
                    Event::OverviewOpenedOrClosed { is_open: opened } => {
                        println!("Overview toggled: {opened}");
                    }
                    Event::ConfigLoaded { failed } => {
                        let status = if failed {
                            "with an error"
                        } else {
                            "successfully"
                        };
                        println!("Config loaded {status}");
                    }
                    Event::ScreenshotCaptured { path } => {
                        let mut parts = vec![];
                        parts.push("copied to clipboard".to_string());
                        if let Some(path) = &path {
                            parts.push(format!("saved to {path}"));
                        }
                        let description = parts.join(" and ");
                        println!("Screenshot captured: {description}");
                    }
                    Event::CastsChanged { casts } => {
                        println!("Casts changed: {casts:?}");
                    }
                    Event::CastStartedOrChanged { cast } => {
                        println!("Cast started or changed: {cast:?}");
                    }
                    Event::CastStopped { stream_id } => {
                        println!("Cast stopped: stream id {stream_id}");
                    }
                    Event::TouchpadToggled { on } => {
                        println!("Touchpad enabled: {on}");
                    }
                    Event::HotkeyOverlayRequested => {
                        println!("Hotkey overlay requested");
                    }
                    Event::ExitRequested => {
                        println!("Exit requested");
                    }
                    Event::ScreenshotRequested { show_pointer } => {
                        println!("Screenshot requested (show_pointer: {show_pointer})");
                    }
                    Event::CompositorError { message, code } => {
                        println!("Compositor error [{code}]: {message}");
                    }
                    Event::CustomBindTriggered { topic } => {
                        println!("Custom bind triggered: {topic}");
                    }
                    Event::Gesture {
                        id,
                        device,
                        kind,
                        fingers,
                        direction,
                        phase,
                        progress,
                        committed,
                        ..
                    } => {
                        println!(
                            "Gesture {id} ({device:?} {kind:?} {fingers}f {direction:?}) {phase:?} progress={progress:.2} committed={committed}"
                        );
                    }
                    Event::StateChanged { ephemeral } => {
                        println!("State changed (ephemeral: {ephemeral})");
                    }
                    Event::MinimizedWindowsChanged { window_ids } => {
                        println!("Minimized windows changed: {window_ids:?}");
                    }
                    Event::GamingModeChanged { active, window_id } => {
                        println!("Gaming mode changed: active={active} window_id={window_id:?}");
                    }
                    Event::ScratchpadToggled {
                        name,
                        visible,
                        window_id,
                    } => {
                        println!(
                            "Scratchpad '{name}' toggled: visible={visible} window_id={window_id:?}"
                        );
                    }
                    Event::WorkspaceLayoutChanged {
                        workspace_id,
                        layout_mode,
                    } => {
                        println!(
                            "Workspace {workspace_id} layout changed: {layout_mode}"
                        );
                    }
                    Event::DwtToggled { enabled } => {
                        println!("Touchpad DWT enabled: {enabled}");
                    }
                    Event::ShaderUpdated {
                        slot,
                        enabled,
                        revision,
                    } => {
                        println!("Shader '{slot}' updated: enabled={enabled} rev={revision}");
                    }
                    Event::BackdropLuminanceChanged {
                        id,
                        luminance,
                        is_light,
                    } => {
                        println!(
                            "Backdrop luminance '{id}': luminance={luminance:.3} is_light={is_light}"
                        );
                    }
                }
            }
        }
        Msg::OverviewState => {
            let Response::OverviewState(response) = response else {
                bail!("unexpected response: expected Overview, got {response:?}");
            };

            if json {
                let response =
                    serde_json::to_string(&response).context("error formatting response")?;
                println!("{response}");
                return Ok(());
            }

            let Overview { is_open } = response;
            if is_open {
                println!("Overview is open.");
            } else {
                println!("Overview is closed.");
            }
        }
        Msg::Casts => {
            let Response::Casts(mut casts) = response else {
                bail!("unexpected response: expected Casts, got {response:?}");
            };

            if json {
                let casts = serde_json::to_string(&casts).context("error formatting response")?;
                println!("{casts}");
                return Ok(());
            }

            if casts.is_empty() {
                println!("No screencasts.");
                return Ok(());
            }

            casts.sort_by_key(|c| (c.session_id, c.stream_id));
            for cast in casts {
                print_cast(&cast);
                println!();
            }
        }
        Msg::RawRequest => {
            let output = serde_json::to_string(&response).context("error formatting response")?;
            println!("{output}");

            if is_event_stream {
                let mut read_event = socket.read_events();
                loop {
                    let event = read_event().context("error reading event from niri")?;
                    let event = serde_json::to_string(&event).context("error formatting event")?;
                    println!("{event}");
                }
            }
        }
    }

    Ok(())
}

fn print_output(output: Output) -> anyhow::Result<()> {
    let Output {
        name,
        make,
        model,
        serial,
        physical_size,
        modes,
        current_mode,
        is_custom_mode,
        vrr_supported,
        vrr_enabled,
        logical,
        max_bpc,
    } = output;

    let serial = serial.as_deref().unwrap_or("Unknown");
    println!(r#"Output "{make} {model} {serial}" ({name})"#);

    let print_qualifier = |is_preferred: bool, is_current: bool, is_custom_mode: bool| {
        let mut qualifier = Vec::new();
        if is_current {
            qualifier.push("current");
            if is_custom_mode {
                qualifier.push("custom");
            };
        };

        if is_preferred {
            qualifier.push("preferred");
        };

        if qualifier.is_empty() {
            String::new()
        } else {
            format!(" ({})", qualifier.join(", "))
        }
    };

    if let Some(current) = current_mode {
        let mode = *modes
            .get(current)
            .context("invalid response: current mode does not exist")?;
        let Mode {
            width,
            height,
            refresh_rate,
            is_preferred,
        } = mode;
        let refresh = refresh_rate as f64 / 1000.;

        // This is technically the current mode, but the println below already specifies that.
        let qualifier = print_qualifier(is_preferred, false, is_custom_mode);
        println!("  Current mode: {width}x{height} @ {refresh:.3} Hz{qualifier}");
    } else {
        println!("  Disabled");
    }

    if vrr_supported {
        let enabled = if vrr_enabled { "enabled" } else { "disabled" };
        println!("  Variable refresh rate: supported, {enabled}");
    } else {
        println!("  Variable refresh rate: not supported");
    }

    if let Some((width, height)) = physical_size {
        println!("  Physical size: {width}x{height} mm");
    } else {
        println!("  Physical size: unknown");
    }

    if let Some(logical) = logical {
        let LogicalOutput {
            x,
            y,
            width,
            height,
            scale,
            transform,
        } = logical;
        println!("  Logical position: {x}, {y}");
        println!("  Logical size: {width}x{height}");
        println!("  Scale: {scale}");

        let transform = match transform {
            Transform::Normal => "normal",
            Transform::_90 => "90° counter-clockwise",
            Transform::_180 => "180°",
            Transform::_270 => "270° counter-clockwise",
            Transform::Flipped => "flipped horizontally",
            Transform::Flipped90 => "90° counter-clockwise, flipped horizontally",
            Transform::Flipped180 => "flipped vertically",
            Transform::Flipped270 => "270° counter-clockwise, flipped horizontally",
        };
        println!("  Transform: {transform}");
    }

    if let Some(max_bpc) = max_bpc {
        println!("  Max bits per channel: {max_bpc}");
    }

    println!("  Available modes:");
    for (idx, mode) in modes.into_iter().enumerate() {
        let Mode {
            width,
            height,
            refresh_rate,
            is_preferred,
        } = mode;
        let refresh = refresh_rate as f64 / 1000.;

        let is_current = Some(idx) == current_mode;
        let qualifier = print_qualifier(is_preferred, is_current, is_custom_mode);

        println!("    {width}x{height}@{refresh:.3}{qualifier}");
    }
    Ok(())
}

fn print_window(window: &Window) {
    let focused = if window.is_focused { " (focused)" } else { "" };
    let urgent = if window.is_urgent { " (urgent)" } else { "" };
    println!("Window ID {}:{focused}{urgent}", window.id);

    if let Some(title) = &window.title {
        println!("  Title: \"{title}\"");
    } else {
        println!("  Title: (unset)");
    }

    if let Some(app_id) = &window.app_id {
        println!("  App ID: \"{app_id}\"");
    } else {
        println!("  App ID: (unset)");
    }

    println!(
        "  Is floating: {}",
        if window.is_floating { "yes" } else { "no" }
    );

    if let Some(pid) = window.pid {
        println!("  PID: {pid}");
    } else {
        println!("  PID: (unknown)");
    }

    if let Some(workspace_id) = window.workspace_id {
        println!("  Workspace ID: {workspace_id}");
    } else {
        println!("  Workspace ID: (none)");
    }

    let WindowLayout {
        pos_in_scrolling_layout,
        tile_size,
        window_size,
        tile_pos_in_workspace_view,
        window_offset_in_tile,
        ..
    } = window.layout;

    println!("  Layout:");
    println!(
        "    Tile size: {} x {}",
        fmt_rounded(tile_size.0),
        fmt_rounded(tile_size.1)
    );

    if let Some(pos) = pos_in_scrolling_layout {
        println!("    Scrolling position: column {}, tile {}", pos.0, pos.1);
    }

    if let Some(pos) = tile_pos_in_workspace_view {
        println!(
            "    Workspace-view position: {}, {}",
            fmt_rounded(pos.0),
            fmt_rounded(pos.1)
        );
    }

    println!("    Window size: {} x {}", window_size.0, window_size.1);
    println!(
        "    Window offset in tile: {} x {}",
        fmt_rounded(window_offset_in_tile.0),
        fmt_rounded(window_offset_in_tile.1)
    );
}

fn print_cast(cast: &Cast) {
    let active = if cast.is_active { "" } else { " (inactive)" };
    println!("Cast stream ID {}:{active}", cast.stream_id);
    println!("  Session ID: {}", cast.session_id);

    let kind = match cast.kind {
        CastKind::PipeWire => "PipeWire",
        CastKind::WlrScreencopy => "wlr-screencopy",
        CastKind::ExtImageCopyCapture => "ext-image-copy-capture",
        CastKind::ExtImageCopyCaptureCursor => "ext-image-copy-capture (cursor)",
    };
    println!("  Kind: {kind}");

    match &cast.target {
        CastTarget::Nothing {} => {
            println!("  Target: nothing (cleared)");
        }
        CastTarget::Output { name } => {
            println!("  Target: output \"{name}\"");
        }
        CastTarget::Window { id } => {
            println!("  Target: window {id}");
        }
    }

    if cast.is_dynamic_target {
        println!("  Dynamic cast target");
    }

    if let Some(pid) = cast.pid {
        println!("  PID: {pid}");
    }

    if let Some(node_id) = cast.pw_node_id {
        println!("  PipeWire node ID: {node_id}");
    }
}

fn fmt_rounded(x: f64) -> String {
    let r = x.round();
    if (r - x).abs() <= 0.005 {
        format!("{r}")
    } else {
        format!("{x:.2}")
    }
}

fn ensure_absolute_path(path: &mut String) -> anyhow::Result<()> {
    let p = Path::new(path);
    if p.is_relative() {
        let mut cwd = env::current_dir().context("error getting current working directory")?;
        cwd.push(p);
        match cwd.into_os_string().into_string() {
            Ok(absolute) => *path = absolute,
            Err(cwd) => bail!("couldn't convert absolute path to string: {cwd:?}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use insta::assert_snapshot;

    use super::*;

    #[test]
    fn test_fmt_rounded() {
        assert_snapshot!(fmt_rounded(1.9), @"1.90");
        assert_snapshot!(fmt_rounded(1.994), @"1.99");
        assert_snapshot!(fmt_rounded(1.996), @"2");
        assert_snapshot!(fmt_rounded(2.0), @"2");
        assert_snapshot!(fmt_rounded(2.004), @"2");
        assert_snapshot!(fmt_rounded(2.006), @"2.01");
        assert_snapshot!(fmt_rounded(2.1), @"2.10");
    }
}
