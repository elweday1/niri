#[macro_use]
extern crate tracing;

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::FromRawFd;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::{env, mem};

use calloop::EventLoop;
use clap::{CommandFactory, Parser};
use clap_complete::Shell;
use clap_complete_nushell::Nushell;
use sauce_compositor::cli::{Cli, CompletionShell, Sub};
#[cfg(feature = "dbus")]
use sauce_compositor::dbus;
use sauce_compositor::ipc::client::handle_msg;
use sauce_compositor::niri::State;
use sauce_compositor::utils::spawning::{
    spawn, spawn_sh, store_and_increase_nofile_rlimit, CHILD_DISPLAY, CHILD_ENV,
    REMOVE_ENV_RUST_BACKTRACE, REMOVE_ENV_RUST_LIB_BACKTRACE,
};
use sauce_compositor::utils::{cause_panic, version, xwayland, IS_SYSTEMD_SERVICE};
use sauce_compositor_config::{
    default_init_script_path, default_state_path, has_config, load_config, migrate_legacy, Config,
};
use sauce_compositor_ipc::socket::SOCKET_PATH_ENV;
use sd_notify::NotifyState;
use smithay::reexports::wayland_server::Display;
use tracing_subscriber::EnvFilter;

const DEFAULT_LOG_FILTER: &str = "sauce_compositor=debug,smithay::backend::renderer::gles=error";

#[cfg(feature = "profile-with-tracy-allocations")]
#[global_allocator]
static GLOBAL: tracy_client::ProfiledAllocator<std::alloc::System> =
    tracy_client::ProfiledAllocator::new(std::alloc::System, 100);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Set backtrace defaults if not set.
    if env::var_os("RUST_BACKTRACE").is_none() {
        env::set_var("RUST_BACKTRACE", "1");
        REMOVE_ENV_RUST_BACKTRACE.store(true, Ordering::Relaxed);
    }
    if env::var_os("RUST_LIB_BACKTRACE").is_none() {
        env::set_var("RUST_LIB_BACKTRACE", "0");
        REMOVE_ENV_RUST_LIB_BACKTRACE.store(true, Ordering::Relaxed);
    }

    let directives = env::var("RUST_LOG").unwrap_or_else(|_| DEFAULT_LOG_FILTER.to_owned());
    let env_filter = EnvFilter::builder().parse_lossy(directives);
    tracing_subscriber::fmt()
        .compact()
        .with_writer(io::stderr)
        .with_env_filter(env_filter)
        .with_ansi_sanitization(false)
        .init();

    if env::var_os("NOTIFY_SOCKET").is_some() {
        IS_SYSTEMD_SERVICE.store(true, Ordering::Relaxed);

        #[cfg(not(feature = "systemd"))]
        warn!(
            "running as a systemd service, but systemd support is compiled out. \
             Are you sure you did not forget to set `--features systemd`?"
        );
    }

    let cli = Cli::parse();

    if cli.session {
        if env::var_os("WSL_DISTRO_NAME").is_none() {
            if env::var_os("DISPLAY").is_some() {
                warn!("running as a session but DISPLAY is set, removing it");
                env::remove_var("DISPLAY");
            }
            if env::var_os("WAYLAND_DISPLAY").is_some() {
                warn!("running as a session but WAYLAND_DISPLAY is set, removing it");
                env::remove_var("WAYLAND_DISPLAY");
            }
            if env::var_os("WAYLAND_SOCKET").is_some() {
                warn!("running as a session but WAYLAND_SOCKET is set, removing it");
                env::remove_var("WAYLAND_SOCKET");
            }
        }

        env::set_var("XDG_CURRENT_DESKTOP", "sauce-compositor");
        env::set_var("XDG_SESSION_TYPE", "wayland");
    }

    // Handle subcommands.
    if let Some(subcommand) = cli.subcommand {
        match subcommand {
            Sub::Validate { config } => {
                tracy_client::Client::start();
                let path = resolve_state_path(config);
                load_config(&path)?;
                info!("state file {} is valid", path.display());
                return Ok(());
            }
            Sub::Ctl {
                msg,
                json,
                print_request,
            } => {
                handle_msg(msg, json, print_request)?;
                return Ok(());
            }
            Sub::Panic => cause_panic(),
            Sub::Completions { shell } => {
                match shell {
                    CompletionShell::Nushell => {
                        clap_complete::generate(
                            Nushell,
                            &mut Cli::command(),
                            "sauce-compositor",
                            &mut io::stdout(),
                        );
                    }
                    other => {
                        let generator = Shell::try_from(other).unwrap();
                        clap_complete::generate(
                            generator,
                            &mut Cli::command(),
                            "sauce-compositor",
                            &mut io::stdout(),
                        );
                    }
                }
                return Ok(());
            }
        }
    }

    // Needs to be done before starting Tracy, so that it applies to Tracy's threads.
    sauce_compositor::utils::signals::block_early().unwrap();

    tracy_client::Client::start();
    let _shutdown_tracy = ShutdownTracy;

    info!("starting sauce-compositor version {}", &version());

    // Zero-lockout standalone boot:
    // Load `$XDG_CONFIG_HOME/sauce-compositor/state.json` if present, otherwise boot cleanly with
    // minimal rescue defaults.
    let state_path = resolve_state_path(cli.config);
    env::remove_var("SAUCE_COMPOSITOR_STATE");

    let mut startup_error: Option<String> = None;
    let (initial_state, mut config) = if has_config(&state_path) {
        match migrate_legacy(&state_path).and_then(|_| load_config(&state_path)) {
            Ok(pair) => {
                info!("loaded compositor state from {}", state_path.display());
                pair
            }
            Err(err) => {
                warn!(
                    "failed to load {}: {err}; falling back to rescue defaults",
                    state_path.display()
                );
                startup_error = Some(err.0);
                Config::rescue_defaults()
            }
        }
    } else {
        info!(
            "no state file at {}; booting with zero-lockout rescue defaults",
            state_path.display()
        );
        Config::rescue_defaults()
    };

    let spawn_at_startup = mem::take(&mut config.spawn_at_startup);
    let spawn_sh_at_startup = mem::take(&mut config.spawn_sh_at_startup);
    *CHILD_ENV.write().unwrap() = mem::take(&mut config.environment);

    store_and_increase_nofile_rlimit();

    // Create the main event loop.
    let mut event_loop = EventLoop::<State>::try_new().unwrap();

    // Handle Ctrl+C and other signals.
    sauce_compositor::utils::signals::listen(&event_loop.handle());

    // Create the compositor.
    let display = Display::new().unwrap();
    set_default_max_buffer_size(&display, 1024 * 1024);

    let mut state = State::new(
        config,
        event_loop.handle(),
        event_loop.get_signal(),
        display,
        cli.headless,
        true,
        cli.session,
    )
    .unwrap();

    state.niri.committed_state = initial_state;
    state.niri.state_path = state_path;

    if cli.headless {
        state
            .backend
            .headless()
            .add_output(&mut state.niri, 1, (1920, 1080));
        info!("headless mode active: attached virtual output headless-1 (1920x1080)");
    }

    // Set WAYLAND_DISPLAY for children.
    let socket_name = state.niri.socket_name.as_deref().unwrap();
    env::set_var("WAYLAND_DISPLAY", socket_name);
    info!(
        "listening on Wayland socket: {}",
        socket_name.to_string_lossy()
    );

    // Export unified SAUCE_COMPOSITOR_SOCKET for children immediately.
    if let Some(ipc) = &state.niri.ipc_server {
        if let Some(socket_path) = ipc.socket_path.as_deref() {
            env::set_var(SOCKET_PATH_ENV, socket_path);
            info!("IPC listening on: {}", socket_path.to_string_lossy());
        }
    }

    // Setup xwayland-satellite integration (skip in headless mode).
    if !cli.headless {
        xwayland::satellite::setup(&mut state);
        if let Some(satellite) = &state.niri.satellite {
            let name = satellite.display_name();
            *CHILD_DISPLAY.write().unwrap() = Some(name.to_owned());
            env::set_var("DISPLAY", name);
            info!("listening on X11 socket: {name}");
        } else {
            env::remove_var("DISPLAY");
        }
    }

    if cli.session {
        import_environment();

        #[cfg(feature = "dbus")]
        if !state.niri.config.borrow().input.disable_power_key_handling {
            if let Err(err) = state.niri.inhibit_power_key() {
                warn!("error inhibiting power key: {err:?}");
            }
        }
    }

    #[cfg(feature = "dbus")]
    if !cli.headless {
        dbus::DBusServers::start(&mut state, cli.session);
    }

    #[cfg(feature = "dbus")]
    if cli.session && !cli.headless {
        state.niri.a11y.start();
    }

    if env::var_os("SAUCE_DISABLE_SYSTEM_MANAGER_NOTIFY").is_none_or(|x| x != "1")
        && !cli.headless
    {
        if let Err(err) = sd_notify::notify(&[NotifyState::Ready]) {
            warn!("error notifying systemd: {err:?}");
        };
        if let Err(err) = notify_fd() {
            warn!("error notifying fd: {err:?}");
        }
    }

    // Spawn executable `$XDG_CONFIG_HOME/sauce-compositor/init` if present (bspwmrc/river style).
    if !cli.headless {
        let init_path = default_init_script_path();
        if is_executable_file(&init_path) {
            info!("spawning init script: {}", init_path.display());
            spawn(vec![init_path.into_os_string()], None);
        }
    }

    // Spawn commands from cli and auto-start.
    spawn(cli.command, None);

    for elem in spawn_at_startup {
        spawn(elem.command, None);
    }
    for elem in spawn_sh_at_startup {
        spawn_sh(elem.command, None);
    }

    // Emit startup error on IPC if state.json failed to parse.
    if let Some(message) = startup_error {
        state.ipc_config_loaded(true);
        state.ipc_emit_event(sauce_compositor_ipc::Event::CompositorError {
            message,
            code: String::from("STATE_LOAD_ERROR"),
        });
    }

    // Run the compositor.
    event_loop
        .run(None, &mut state, |state| state.refresh_and_flush_clients())
        .unwrap();

    Ok(())
}

fn resolve_state_path(cli_path: Option<PathBuf>) -> PathBuf {
    cli_path
        .or_else(|| {
            env::var_os("SAUCE_COMPOSITOR_STATE")
                .filter(|x| !x.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(default_state_path)
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

fn import_environment() {
    let variables = [
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_TYPE",
        SOCKET_PATH_ENV,
    ]
    .join(" ");

    let mut init_system_import = String::new();
    if cfg!(feature = "systemd") {
        write!(
            init_system_import,
            "systemctl --user import-environment {variables};"
        )
        .unwrap();
    }
    if cfg!(feature = "dinit") {
        write!(init_system_import, "dinitctl setenv {variables};").unwrap();
    }

    let rv = Command::new("/bin/sh")
        .args([
            "-c",
            &format!(
                "{init_system_import}\
                 hash dbus-update-activation-environment 2>/dev/null && \
                 dbus-update-activation-environment {variables}"
            ),
        ])
        .spawn();
    match rv {
        Ok(mut child) => match child.wait() {
            Ok(status) => {
                if !status.success() {
                    warn!("import environment shell exited with {status}");
                }
            }
            Err(err) => {
                warn!("error waiting for import environment shell: {err:?}");
            }
        },
        Err(err) => {
            warn!("error spawning shell to import environment: {err:?}");
        }
    }
}

fn notify_fd() -> anyhow::Result<()> {
    let fd = match env::var("NOTIFY_FD") {
        Ok(notify_fd) => notify_fd.parse()?,
        Err(env::VarError::NotPresent) => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    env::remove_var("NOTIFY_FD");
    let mut notif = unsafe { File::from_raw_fd(fd) };
    notif.write_all(b"READY=1\n")?;
    Ok(())
}

fn set_default_max_buffer_size(display: &Display<State>, size: usize) {
    use std::ffi::c_void;

    unsafe {
        let lib = libc::dlopen(
            c"libwayland-server.so.0".as_ptr(),
            libc::RTLD_LAZY | libc::RTLD_NOLOAD,
        );
        if lib.is_null() {
            warn!("cannot set default max buffer size: libwayland-server.so.0 is not loaded");
            return;
        }

        let sym = libc::dlsym(lib, c"wl_display_set_default_max_buffer_size".as_ptr());
        if sym.is_null() {
            trace!("wl_display_set_default_max_buffer_size is missing; skipping");
        } else {
            let func: unsafe extern "C" fn(*mut c_void, libc::size_t) = std::mem::transmute(sym);
            let display_ptr = display.handle().backend_handle().display_ptr();
            func(display_ptr.cast(), size);
        }

        libc::dlclose(lib);
    }
}

struct ShutdownTracy;
impl Drop for ShutdownTracy {
    fn drop(&mut self) {
        #[cfg(feature = "profile-with-tracy-ondemand")]
        unsafe {
            tracy_client::sys::___tracy_shutdown_profiler();
        }
    }
}
