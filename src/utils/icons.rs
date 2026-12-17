use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_shm::Format as ShmFormat;
use smithay::wayland::shm::with_buffer_contents;

/// Premultiplied native-endian ARGB32 (BGRA bytes on little-endian) icon bitmap,
/// directly compatible with `cairo::Format::ARgb32` and `Fourcc::Argb8888`.
#[derive(Debug, Clone)]
pub struct IconPixels {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct DesktopAppInfo {
    pub icon_name: Option<String>,
    pub primary_category: Option<String>,
    pub desktop_name: Option<String>,
}

struct IconResolver {
    desktop_index: HashMap<String, DesktopAppInfo>,
    theme_chain: Vec<String>,
    icon_dirs: Vec<PathBuf>,
    icon_path_cache: HashMap<String, Option<PathBuf>>,
    pixel_cache: HashMap<(String, u32), Option<Arc<IconPixels>>>,
}

static RESOLVER: OnceLock<Mutex<IconResolver>> = OnceLock::new();

fn resolver() -> &'static Mutex<IconResolver> {
    RESOLVER.get_or_init(|| Mutex::new(IconResolver::new()))
}

pub fn lookup_desktop_info(app_id: &str) -> Option<DesktopAppInfo> {
    let key = app_id.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    let guard = resolver().lock().unwrap();
    if let Some(info) = guard.desktop_index.get(&key) {
        return Some(info.clone());
    }
    // Try stripping ".desktop" suffix if present, or matching last dot segment (e.g. org.gnome.Nautilus -> nautilus).
    let stripped = key.strip_suffix(".desktop").unwrap_or(&key);
    if let Some(info) = guard.desktop_index.get(stripped) {
        return Some(info.clone());
    }
    if let Some(last) = stripped.rsplit('.').next() {
        if let Some(info) = guard.desktop_index.get(last) {
            return Some(info.clone());
        }
    }
    None
}

pub fn lookup_app_category(app_id: &str) -> Option<String> {
    lookup_desktop_info(app_id).and_then(|d| d.primary_category)
}

pub fn lookup_icon_name_for_app_id(app_id: &str) -> Option<String> {
    lookup_desktop_info(app_id).and_then(|d| d.icon_name)
}

pub fn resolve_icon_pixels(icon_name_or_path: &str, target_px: u32) -> Option<Arc<IconPixels>> {
    let target_px = target_px.clamp(8, 128);
    let key_name = icon_name_or_path.trim();
    if key_name.is_empty() {
        return None;
    }

    let mut guard = resolver().lock().unwrap();
    let cache_key = (key_name.to_string(), target_px);
    if let Some(cached) = guard.pixel_cache.get(&cache_key) {
        return cached.clone();
    }

    let path = guard.find_icon_path(key_name, target_px);
    let pixels = path
        .as_deref()
        .and_then(|p| decode_icon_file(p, target_px))
        .map(Arc::new);

    if guard.pixel_cache.len() > 512 {
        guard.pixel_cache.clear();
    }
    guard.pixel_cache.insert(cache_key, pixels.clone());
    pixels
}

/// Extract the best-matching square SHM icon buffer from `xdg_toplevel_icon_v1`
/// and convert/scale it into premultiplied ARGB32 (`IconPixels`).
pub fn extract_shm_icon_pixels(
    buffers: &[(WlBuffer, i32)],
    target_px: u32,
) -> Option<Arc<IconPixels>> {
    let target_px = target_px.clamp(8, 128);
    if buffers.is_empty() {
        return None;
    }

    // Pick buffer whose physical pixel size is closest to target_px (preferring >= target_px).
    let mut best: Option<(i64, IconPixels)> = None;
    for (buffer, _scale) in buffers {
        let extracted = with_buffer_contents(buffer, |ptr, len, spec| {
            let w = spec.width.max(0) as u32;
            let h = spec.height.max(0) as u32;
            let stride = spec.stride.max(0) as usize;
            let offset = spec.offset.max(0) as usize;
            if w == 0 || h == 0 || stride < (w as usize) * 4 {
                return None;
            }
            let needed = offset.saturating_add(stride.saturating_mul(h as usize));
            if needed > len {
                return None;
            }
            let bytes = unsafe { std::slice::from_raw_parts(ptr.add(offset), stride * h as usize) };
            let mut out = vec![0u8; (w * h * 4) as usize];
            match spec.format {
                ShmFormat::Argb8888 => {
                    for y in 0..h as usize {
                        let src_row = &bytes[y * stride..y * stride + w as usize * 4];
                        let dst_row = &mut out[y * w as usize * 4..(y + 1) * w as usize * 4];
                        dst_row.copy_from_slice(src_row);
                    }
                }
                ShmFormat::Xrgb8888 => {
                    for y in 0..h as usize {
                        let src_row = &bytes[y * stride..y * stride + w as usize * 4];
                        let dst_row = &mut out[y * w as usize * 4..(y + 1) * w as usize * 4];
                        for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                            d[0] = s[0];
                            d[1] = s[1];
                            d[2] = s[2];
                            d[3] = 255;
                        }
                    }
                }
                ShmFormat::Abgr8888 => {
                    for y in 0..h as usize {
                        let src_row = &bytes[y * stride..y * stride + w as usize * 4];
                        let dst_row = &mut out[y * w as usize * 4..(y + 1) * w as usize * 4];
                        for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                            d[0] = s[2];
                            d[1] = s[1];
                            d[2] = s[0];
                            d[3] = s[3];
                        }
                    }
                }
                ShmFormat::Xbgr8888 => {
                    for y in 0..h as usize {
                        let src_row = &bytes[y * stride..y * stride + w as usize * 4];
                        let dst_row = &mut out[y * w as usize * 4..(y + 1) * w as usize * 4];
                        for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                            d[0] = s[2];
                            d[1] = s[1];
                            d[2] = s[0];
                            d[3] = 255;
                        }
                    }
                }
                _ => return None,
            }
            Some(IconPixels {
                width: w,
                height: h,
                data: out,
            })
        })
        .ok()
        .flatten();

        if let Some(pix) = extracted {
            let diff = (pix.width as i64 - target_px as i64).abs()
                + if pix.width < target_px { 1000 } else { 0 };
            if best.as_ref().is_none_or(|(b_diff, _)| diff < *b_diff) {
                best = Some((diff, pix));
            }
        }
    }

    let (_, pix) = best?;
    let scaled = if pix.width == target_px && pix.height == target_px {
        pix
    } else {
        resize_premul_bgra(&pix, target_px, target_px)
    };
    Some(Arc::new(scaled))
}

/// Writes premultiplied BGRA `IconPixels` to a runtime PNG file under
/// `$XDG_RUNTIME_DIR/niri-toplevel-icons/win-<id>-v<ver>.png` (un-premultiplying to straight RGBA)
/// so external shells/docks consuming Niri IPC `icon_name` can render dynamic `xdg_toplevel_icon_v1`
/// pixel buffers directly.
pub fn write_icon_pixels_to_runtime_png(
    win_id: u64,
    version: u64,
    pix: &IconPixels,
) -> Option<PathBuf> {
    if pix.width == 0 || pix.height == 0 {
        return None;
    }
    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join("niri-toplevel-icons");
    fs::create_dir_all(&dir).ok()?;

    let final_path = dir.join(format!("win-{win_id}-v{version}.png"));
    let tmp_path = dir.join(format!(".win-{win_id}-v{version}.png.tmp"));

    let mut rgba = vec![0u8; (pix.width * pix.height * 4) as usize];
    for (src, dst) in pix.data.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
        let (b, g, r, a) = (src[0], src[1], src[2], src[3]);
        if a == 0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            dst.copy_from_slice(&[r, g, b, 255]);
        } else {
            let a32 = a as u32;
            dst[0] = ((r as u32 * 255 + a32 / 2) / a32).min(255) as u8;
            dst[1] = ((g as u32 * 255 + a32 / 2) / a32).min(255) as u8;
            dst[2] = ((b as u32 * 255 + a32 / 2) / a32).min(255) as u8;
            dst[3] = a;
        }
    }

    {
        let file = File::create(&tmp_path).ok()?;
        let w = std::io::BufWriter::new(file);
        let mut encoder = png::Encoder::new(w, pix.width, pix.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
    }

    fs::rename(&tmp_path, &final_path).ok()?;
    Some(final_path)
}

pub fn remove_runtime_icon_png(path: &Path) {
    let _ = fs::remove_file(path);
}

#[derive(Default)]
struct HeliumFaviconCache {
    mtime: Option<std::time::SystemTime>,
    version: u64,
    by_title: HashMap<String, String>,
    by_host: HashMap<String, String>,
}

static HELIUM_FAVICONS: OnceLock<Mutex<HeliumFaviconCache>> = OnceLock::new();

pub fn helium_favicons_version() -> u64 {
    HELIUM_FAVICONS
        .get()
        .map(|c| c.lock().unwrap().version)
        .unwrap_or(0)
}

/// Resolves a live website favicon PNG from `$XDG_RUNTIME_DIR/helium-favicons/map.json`
/// (cached by file mtime) for Helium / Chromium `--app=` windows so Niri's top tab bar
/// displays the real site favicon instead of Chromium's generic browser logo.
pub fn lookup_helium_favicon_pixels(
    app_id: Option<&str>,
    title: Option<&str>,
    target_px: u32,
) -> Option<Arc<IconPixels>> {
    let aid = app_id?;
    if aid != "helium" && !aid.starts_with("chrome-") {
        return None;
    }

    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let map_path = base.join("helium-favicons").join("map.json");
    let mtime = fs::metadata(&map_path).ok()?.modified().ok()?;

    let cache = HELIUM_FAVICONS.get_or_init(|| Mutex::new(HeliumFaviconCache::default()));
    let mut guard = cache.lock().unwrap();
    if guard.mtime != Some(mtime) {
        if let Ok(raw) = fs::read_to_string(&map_path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                guard.by_title.clear();
                guard.by_host.clear();
                if let Some(obj) = val.get("byTitle").and_then(|v| v.as_object()) {
                    for (k, v) in obj {
                        if let Some(s) = v.as_str() {
                            guard.by_title.insert(k.clone(), s.to_string());
                        }
                    }
                }
                if let Some(obj) = val.get("byHost").and_then(|v| v.as_object()) {
                    for (k, v) in obj {
                        if let Some(s) = v.as_str() {
                            guard.by_host.insert(k.clone(), s.to_string());
                        }
                    }
                }
                guard.mtime = Some(mtime);
                guard.version = guard.version.wrapping_add(1);
            }
        }
    }

    let mut png_path: Option<String> = None;
    if let Some(t) = title {
        let trimmed = t.trim();
        let stripped = trimmed
            .strip_suffix(" - Helium")
            .or_else(|| trimmed.strip_suffix(" — Helium"))
            .unwrap_or(trimmed)
            .trim();
        png_path = guard
            .by_title
            .get(trimmed)
            .or_else(|| guard.by_title.get(stripped))
            .cloned();
    }
    if png_path.is_none() && aid.starts_with("chrome-") {
        let rest = &aid["chrome-".len()..];
        let host = rest
            .split("__")
            .next()
            .unwrap_or(rest)
            .strip_suffix("-Default")
            .unwrap_or(rest)
            .to_ascii_lowercase();
        png_path = guard.by_host.get(&host).cloned();
    }
    drop(guard);

    let path_str = png_path?;
    resolve_icon_pixels(&path_str, target_px)
}

/// Clean redundant trailing app-name suffixes (e.g. `"main.rs — Visual Studio Code"` -> `"main.rs"`)
/// when the tab already displays the application icon.
pub fn clean_tab_title(title: &str, app_id: Option<&str>) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return app_id.unwrap_or("Window").to_string();
    }

    let desktop_name = app_id
        .and_then(lookup_desktop_info)
        .and_then(|d| d.desktop_name);

    for sep in [" — ", " - ", " | ", " – "] {
        if let Some((prefix, suffix)) = trimmed.rsplit_once(sep) {
            let prefix = prefix.trim();
            let suffix_lc = suffix.trim().to_ascii_lowercase();
            if prefix.is_empty() || suffix_lc.is_empty() {
                continue;
            }
            let matches_desktop = desktop_name
                .as_deref()
                .is_some_and(|dn| suffix_lc == dn.to_ascii_lowercase());
            let matches_app_id = app_id.is_some_and(|aid| {
                let aid_lc = aid.to_ascii_lowercase();
                let short = aid_lc.rsplit('.').next().unwrap_or(&aid_lc);
                suffix_lc == aid_lc || suffix_lc == short
            });
            if matches_desktop || matches_app_id {
                return prefix.to_string();
            }
        }
    }

    trimmed.to_string()
}

impl IconResolver {
    fn new() -> Self {
        let mut desktop_index = HashMap::new();
        for dir in desktop_app_dirs() {
            scan_desktop_dir(&dir, &mut desktop_index);
        }

        let icon_dirs = icon_base_dirs();
        let theme_chain = detect_icon_theme_chain(&icon_dirs);

        Self {
            desktop_index,
            theme_chain,
            icon_dirs,
            icon_path_cache: HashMap::new(),
            pixel_cache: HashMap::new(),
        }
    }

    fn find_icon_path(&mut self, name_or_path: &str, target_px: u32) -> Option<PathBuf> {
        let p = Path::new(name_or_path);
        if p.is_absolute() && p.is_file() {
            return Some(p.to_path_buf());
        }

        let cache_key = format!("{name_or_path}@{target_px}");
        if let Some(cached) = self.icon_path_cache.get(&cache_key) {
            return cached.clone();
        }

        let found = self.search_theme_icon(name_or_path, target_px);
        if self.icon_path_cache.len() > 1024 {
            self.icon_path_cache.clear();
        }
        self.icon_path_cache.insert(cache_key, found.clone());
        found
    }

    fn search_theme_icon(&self, name: &str, target_px: u32) -> Option<PathBuf> {
        // Preferred size directories in descending sharpness order for tab icons.
        let size_candidates: &[&str] = if target_px <= 24 {
            &["scalable", "24x24", "32x32", "48x48", "22x22", "16x16", "64x64", "128x128", "256x256"]
        } else {
            &["scalable", "48x48", "32x32", "64x64", "128x128", "256x256", "24x24", "16x16"]
        };
        const SUBDIRS: &[&str] = &["apps", "places", "categories", "mimetypes", "devices", "actions", "status"];
        const EXTS: &[&str] = &["svg", "png"];

        for theme in &self.theme_chain {
            for base in &self.icon_dirs {
                let theme_dir = base.join(theme);
                if !theme_dir.is_dir() {
                    continue;
                }
                for size in size_candidates {
                    let size_dir = theme_dir.join(size);
                    if size_dir.is_dir() {
                        for sub in SUBDIRS {
                            // Standard layout: <theme>/<size>/<subdir>/<name>.<ext>
                            let dir1 = size_dir.join(sub);
                            if dir1.is_dir() {
                                for ext in EXTS {
                                    let cand = dir1.join(format!("{name}.{ext}"));
                                    if cand.is_file() {
                                        return Some(cand);
                                    }
                                }
                            }
                        }
                    }
                    for sub in SUBDIRS {
                        // Papirus/Breeze layout: <theme>/<subdir>/<size>/<name>.<ext>
                        let dir2 = theme_dir.join(sub).join(size);
                        if dir2.is_dir() {
                            for ext in EXTS {
                                let cand = dir2.join(format!("{name}.{ext}"));
                                if cand.is_file() {
                                    return Some(cand);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Fallback: /usr/share/pixmaps and ~/.local/share/icons root
        for base in &self.icon_dirs {
            for ext in EXTS {
                let cand = base.join(format!("{name}.{ext}"));
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        let pixmaps = Path::new("/usr/share/pixmaps");
        for ext in EXTS {
            let cand = pixmaps.join(format!("{name}.{ext}"));
            if cand.is_file() {
                return Some(cand);
            }
        }

        None
    }
}

fn desktop_app_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = env::var("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".local/share/applications"));
        dirs.push(home.join(".local/share/flatpak/exports/share/applications"));
    }
    if let Ok(xdg_data_home) = env::var("XDG_DATA_HOME") {
        let p = PathBuf::from(xdg_data_home).join("applications");
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    let xdg_dirs = env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
    for entry in xdg_dirs.split(':').filter(|s| !s.is_empty()) {
        let p = PathBuf::from(entry).join("applications");
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    let flatpak_sys = PathBuf::from("/var/lib/flatpak/exports/share/applications");
    if !dirs.contains(&flatpak_sys) {
        dirs.push(flatpak_sys);
    }
    dirs
}

fn icon_base_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = env::var("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".local/share/icons"));
        dirs.push(home.join(".icons"));
        dirs.push(home.join(".local/share/flatpak/exports/share/icons"));
    }
    let xdg_dirs = env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
    for entry in xdg_dirs.split(':').filter(|s| !s.is_empty()) {
        let p = PathBuf::from(entry).join("icons");
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    let flatpak_sys = PathBuf::from("/var/lib/flatpak/exports/share/icons");
    if !dirs.contains(&flatpak_sys) {
        dirs.push(flatpak_sys);
    }
    dirs
}

fn detect_icon_theme_chain(icon_dirs: &[PathBuf]) -> Vec<String> {
    let mut initial = Vec::new();
    if let Ok(home) = env::var("HOME") {
        let home = PathBuf::from(home);
        for rel in [".config/gtk-4.0/settings.ini", ".config/gtk-3.0/settings.ini"] {
            if let Ok(contents) = fs::read_to_string(home.join(rel)) {
                for line in contents.lines() {
                    let line = line.trim();
                    if let Some(rest) = line.strip_prefix("gtk-icon-theme-name") {
                        if let Some(val) = rest.split_once('=').map(|(_, v)| v.trim()) {
                            if !val.is_empty() && !initial.iter().any(|t| t == val) {
                                initial.push(val.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    if initial.is_empty() {
        initial.push("Adwaita".to_string());
    }

    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    let mut queue = initial;
    while let Some(theme) = queue.first().cloned() {
        queue.remove(0);
        if !seen.insert(theme.clone()) {
            continue;
        }
        chain.push(theme.clone());
        // Read Inherits= from index.theme
        for base in icon_dirs {
            let idx = base.join(&theme).join("index.theme");
            if let Ok(contents) = fs::read_to_string(idx) {
                for line in contents.lines() {
                    if let Some(val) = line.trim().strip_prefix("Inherits=") {
                        for parent in val.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                            if !seen.contains(parent) {
                                queue.push(parent.to_string());
                            }
                        }
                        break;
                    }
                }
                break;
            }
        }
    }
    for fallback in ["Adwaita", "hicolor"] {
        if !seen.contains(fallback) {
            chain.push(fallback.to_string());
        }
    }
    chain
}

fn scan_desktop_dir(dir: &Path, out: &mut HashMap<String, DesktopAppInfo>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let Ok(contents) = fs::read_to_string(&path) else {
            continue;
        };
        let Some((info, wm_class)) = parse_desktop_file(&contents) else {
            continue;
        };
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            let key = stem.to_ascii_lowercase();
            out.entry(key).or_insert_with(|| info.clone());
            if let Some(short) = stem.rsplit('.').next() {
                let short_key = short.to_ascii_lowercase();
                out.entry(short_key).or_insert_with(|| info.clone());
            }
        }
        if let Some(wm) = wm_class {
            let wm_key = wm.to_ascii_lowercase();
            out.entry(wm_key).or_insert(info);
        }
    }
}

fn parse_desktop_file(contents: &str) -> Option<(DesktopAppInfo, Option<String>)> {
    let mut in_entry = false;
    let mut icon_name = None;
    let mut categories = None;
    let mut desktop_name = None;
    let mut wm_class = None;

    for raw in contents.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some(val) = line.strip_prefix("Icon=") {
            if !val.trim().is_empty() {
                icon_name = Some(val.trim().to_string());
            }
        } else if let Some(val) = line.strip_prefix("Categories=") {
            categories = normalize_primary_category(val);
        } else if let Some(val) = line.strip_prefix("Name=") {
            if desktop_name.is_none() && !val.trim().is_empty() {
                desktop_name = Some(val.trim().to_string());
            }
        } else if let Some(val) = line.strip_prefix("StartupWMClass=") {
            if !val.trim().is_empty() {
                wm_class = Some(val.trim().to_string());
            }
        }
    }

    if icon_name.is_none() && categories.is_none() && desktop_name.is_none() {
        return None;
    }

    Some((
        DesktopAppInfo {
            icon_name,
            primary_category: categories,
            desktop_name,
        },
        wm_class,
    ))
}

fn normalize_primary_category(raw: &str) -> Option<String> {
    // Specific buckets checked first so e.g. WebBrowser wins over generic Network.
    const PRIORITY: &[(&str, &str)] = &[
        ("WebBrowser", "WebBrowser"),
        ("TerminalEmulator", "TerminalEmulator"),
        ("FileManager", "FileManager"),
        ("InstantMessaging", "InstantMessaging"),
        ("Chat", "InstantMessaging"),
        ("Email", "InstantMessaging"),
        ("IDE", "Development"),
        ("TextEditor", "Development"),
        ("Development", "Development"),
        ("Office", "Office"),
        ("WordProcessor", "Office"),
        ("Spreadsheet", "Office"),
        ("Viewer", "Viewer"),
        ("Graphics", "Graphics"),
        ("AudioVideo", "AudioVideo"),
        ("Player", "AudioVideo"),
        ("Game", "Game"),
        ("Settings", "Settings"),
        ("System", "System"),
        ("Utility", "Utility"),
        ("Network", "Network"),
    ];

    let cats: Vec<&str> = raw
        .split(';')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    for (needle, bucket) in PRIORITY {
        if cats.iter().any(|c| c.eq_ignore_ascii_case(needle)) {
            return Some((*bucket).to_string());
        }
    }
    None
}

fn decode_icon_file(path: &Path, target_px: u32) -> Option<IconPixels> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "svg" => decode_svg(path, target_px),
        "png" => decode_png(path, target_px),
        _ => None,
    }
}

fn decode_svg(path: &Path, target_px: u32) -> Option<IconPixels> {
    let bytes = fs::read(path).ok()?;
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(&bytes, &opt).ok()?;
    let size = tree.size();
    let sx = target_px as f32 / size.width().max(1.0);
    let sy = target_px as f32 / size.height().max(1.0);
    let scale = sx.min(sy);
    let tx = (target_px as f32 - size.width() * scale) * 0.5;
    let ty = (target_px as f32 - size.height() * scale) * 0.5;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(tx, ty);

    let mut pixmap = resvg::tiny_skia::Pixmap::new(target_px, target_px)?;
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // tiny_skia stores premultiplied RGBA; convert to premultiplied BGRA (native ARGB32 on LE).
    let mut data = pixmap.take();
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some(IconPixels {
        width: target_px,
        height: target_px,
        data,
    })
}

fn decode_png(path: &Path, target_px: u32) -> Option<IconPixels> {
    let file = File::open(path).ok()?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    if buf_size > 16 * 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let w = info.width;
    let h = info.height;
    if w == 0 || h == 0 {
        return None;
    }
    let bytes = &buf[..info.buffer_size()];
    let mut bgra = vec![0u8; (w * h * 4) as usize];

    match info.color_type {
        png::ColorType::Rgba => {
            for (s, d) in bytes.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
                let a = s[3] as u32;
                d[0] = ((s[2] as u32 * a + 127) / 255) as u8;
                d[1] = ((s[1] as u32 * a + 127) / 255) as u8;
                d[2] = ((s[0] as u32 * a + 127) / 255) as u8;
                d[3] = s[3];
            }
        }
        png::ColorType::Rgb => {
            for (s, d) in bytes.chunks_exact(3).zip(bgra.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (s, d) in bytes.chunks_exact(2).zip(bgra.chunks_exact_mut(4)) {
                let a = s[1] as u32;
                let v = ((s[0] as u32 * a + 127) / 255) as u8;
                d[0] = v;
                d[1] = v;
                d[2] = v;
                d[3] = s[1];
            }
        }
        png::ColorType::Grayscale => {
            for (&g, d) in bytes.iter().zip(bgra.chunks_exact_mut(4)) {
                d[0] = g;
                d[1] = g;
                d[2] = g;
                d[3] = 255;
            }
        }
        _ => return None,
    }

    let pix = IconPixels {
        width: w,
        height: h,
        data: bgra,
    };
    if w == target_px && h == target_px {
        Some(pix)
    } else {
        Some(resize_premul_bgra(&pix, target_px, target_px))
    }
}

fn resize_premul_bgra(src: &IconPixels, dst_w: u32, dst_h: u32) -> IconPixels {
    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];
    let sw = src.width.max(1) as f32;
    let sh = src.height.max(1) as f32;
    let dw = dst_w.max(1) as f32;
    let dh = dst_h.max(1) as f32;

    for y in 0..dst_h {
        let fy = ((y as f32 + 0.5) * sh / dh - 0.5).clamp(0.0, sh - 1.0);
        let y0 = fy.floor() as u32;
        let y1 = (y0 + 1).min(src.height - 1);
        let wy = fy - y0 as f32;

        for x in 0..dst_w {
            let fx = ((x as f32 + 0.5) * sw / dw - 0.5).clamp(0.0, sw - 1.0);
            let x0 = fx.floor() as u32;
            let x1 = (x0 + 1).min(src.width - 1);
            let wx = fx - x0 as f32;

            let i00 = ((y0 * src.width + x0) * 4) as usize;
            let i10 = ((y0 * src.width + x1) * 4) as usize;
            let i01 = ((y1 * src.width + x0) * 4) as usize;
            let i11 = ((y1 * src.width + x1) * 4) as usize;
            let di = ((y * dst_w + x) * 4) as usize;

            for c in 0..4 {
                let v00 = src.data[i00 + c] as f32;
                let v10 = src.data[i10 + c] as f32;
                let v01 = src.data[i01 + c] as f32;
                let v11 = src.data[i11 + c] as f32;
                let top = v00 + (v10 - v00) * wx;
                let bot = v01 + (v11 - v01) * wx;
                let v = top + (bot - top) * wy;
                out[di + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    IconPixels {
        width: dst_w,
        height: dst_h,
        data: out,
    }
}
