# Handoff: sauce config split and blur kernel

Written: 2026-12-20 20:09 GMT.

Every claim here was true when written, but state may have moved on. Before acting, check branches, commits, the running session, and the installed binary.

## Goal

Replace the compositor's single `state.json` with a flat set of JSON files, add a user-replaceable blur kernel as a shader, and clean up the config model. The user's rules: git-track every change surgically, never stage other people's work, and don't touch the live config or installed binary without an explicit go-ahead.

## Where things are

**Compositor repo** `~/.gemini/antigravity/scratch/sauce-compositor`
- Your main working tree is on `textproto-config` (HEAD `8ca5aec6`), with about 35 uncommitted files from someone else. It does not compile: the gesture types are missing. Do not commit into it or stage whole files.
- Work is on branch `split-config`, in worktree `/tmp/opencode/split-wt`, HEAD `d22454bd`. It builds and passes tests.
- Branch `main` is at `5261c013`, untouched by this work.

**Shell repo** `~/.gemini/antigravity/scratch/shell`
- Main is at `fbb7bf7` with about 220 uncommitted entries, which are not ours.
- Branch `config-split`, in worktree `/tmp/opencode/shell-wt`, HEAD `6df07bf`. It is four commits on top of `fbb7bf7`: glass removed, `prefer_no_csd` moved into layout, `spawn_at_startup` removed, `BlurKernel` slot added. Typecheck passes. The full test suite passes 269 of 271. The one failing test, a user CSS theme test, also fails at HEAD. The other, a skipped test, is pre-existing.

## Commits on `split-config`, newest first

- `d22454bd` regenerate schema with closed objects
- `91688a31` reject unknown fields in config payloads
- `dad9f29d` list shader slots in the config schema
- `58b773c8` delete the textproto schema pipeline
- `087e9363`, `d5b12afb` prefer_no_csd moved into layout
- `a62a8b60`, `f8aa472e`, `3e75174e` glass removed, schema regenerated
- `ecac317c` blur tuning read from the Backdrop shader slot's uniforms
- `e0803da7`, `99ae0219` blur kernel wired into the renderer and config
- `8896debf` blur pass sources built around a user kernel
- `a0aa115b` `BlurKernel` shader slot added
- `f2673025` spawn_at_startup removed
- earlier: `c8b24105` sticky and above-fullscreen window rules applied on map; `ab332557` split files as JSON; `f10dc958` flat layout; `a98eb5ab`; `5f6183f8`; `ce0b1cf5`; `8ca5aec6`

## Config layout

Seven JSON files live next to `state.json`, grouped by topic. Each is a partial `CompositorState`. Missing files mean defaults.
- `keybinds.json`: `keybinds`
- `rules.json`: `window_rules`, `layer_rules`
- `layout.json`: `layout`, `input`, `overview`, `gaming_mode`
- `appearance.json`: `shaders`, `animations`
- `outputs.json`: `outputs`
- `session.json`: `workspaces`, `scratchpads`, `environment`

Migration runs once at boot. It moves `prefer_no_csd` into layout, moves `glass` into the `Backdrop` slot's uniforms, drops `spawn_at_startup`, and refuses any other unknown key. It renames `state.json` to `state.json.migrated`. Saves are refused while `state.json` is unmigrated. Code: `sauce-compositor-config/src/split.rs`.

## Blur kernel

- `ShaderSlot::BlurKernel` holds GLSL that defines `vec4 blur_kernel(vec2 uv, vec2 half_pixel, float offset)` and calls `sample_linear(uv)`.
- `Backdrop` tuning (`passes`, `offset`, `noise`, `saturation`) is read from the `Backdrop` slot's uniforms.
- The renderer is in `src/render_helpers/blur.rs`, `shaders/mod.rs` (`sync_blur_kernel`), and `effect_buffer.rs`. A kernel that fails to compile keeps the built-in blur. Each kernel change leaks one GL program until restart.
- Not tested on a GPU. The kernel cannot take its own uniforms yet.

## Live state, not touched

- Installed binary: `~/.local/bin/sauce-compositor`, dated Dec 17, 182 MB. The running session uses this binary, so relogin would not run the split code.
- Split build: `~/.cache/split-config-target/release/sauce-compositor`, built 20:08, not installed.
- Config: `~/.config/sauce-compositor/` still has only `state.json` (old format). Migration has not run.
- Backups: `~/.cache/sauce-config-backup/` holds `sauce-compositor.bin` (the installed binary) and `config-dir/`. `/tmp/opencode/config-backup/` has a copy of the config.
- Rollback: restore the binary, and rename `state.json.migrated` back to `state.json`.
- `/tmp` is a 14 GB tmpfs with 1.1 GB free. Build with `CARGO_TARGET_DIR` on the home disk.

## Decided by the user

- Install the split build and migrate the live config, then relogin to test. Approved. Not yet done.
- The installed build will not include the uncommitted gesture work.
- Scratchpads stay in the compositor for now.
- Strict unknown-field rejection on config payloads: yes.

## Open

- Live test: install, migrate, relogin, then check the default blur look and try the test kernel from the blur section above. Note: the live shell's working tree may still send removed keys. Check that before relying on it.
- Merge plan for `split-config` into `textproto-config` and then `main`. This depends on how the gesture work is resolved.
- Shell merge plan for `config-split` into shell `main`.
- Visual check: the migrated config swaps glass values (passes 2, offset 1.65) for the same numbers in the `Backdrop` slot, so the look should match. Confirm by eye.
- Not done: `deny_unknown_fields` is only on config structs, not on the IPC request and event types in `sauce-compositor-ipc/src/lib.rs`.
- Not done: kernel uniforms, GL program cleanup, upstream niri sync, schema license.

## Suggested skills

- `browser`: to check the shell in the browser, if the live test needs it.
- `opencode`: for questions about OpenCode itself.
