/// Config loading and startup utilities for glyx-core.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use glyx_renderer::peniko;
use glyx_runtime::JsPlugin;
use glyx_security::Capabilities;

use crate::{DevModeConfig, WindowConfig, SplashState, SplashFrame, StartupMode, RenderMode};
use glyx_gpu::GpuTier;
use glyx_renderer::{BackendKind};

// ── Config JSON structs ───────────────────────────────────────────────────────

/// Splash screen configuration from `glyx.config.json`.
#[derive(serde::Deserialize, Default)]
pub(super) struct SplashCfgJson {
    pub(super) image:       Option<String>,
    pub(super) background:  Option<String>,
    #[serde(rename = "minimumMs", default)]
    pub(super) minimum_ms:  u64,
    /// Max fraction (0.0-1.0) of the smaller window dimension `image` may
    /// occupy. Default 0.5 when unset — see `SplashState::image_scale`.
    #[serde(rename = "imageScale")]
    pub(super) image_scale: Option<f64>,
}

/// Auto-updater origin from `glyx.config.json`'s `updater` block.
#[derive(serde::Deserialize)]
pub(super) struct UpdaterCfgJson {
    pub(super) owner:    String,
    pub(super) repo:     String,
    #[serde(rename = "binName")]
    pub(super) bin_name: String,
    /// The public keys the app trusts for its own updates (see `trust_update_keys_from_config`).
    #[serde(default, rename = "publicKeys")]
    pub(super) public_keys: Vec<UpdateKeyJson>,
}

/// One entry of `updater.publicKeys`: `{ "id": "main", "key": "<base64 or hex of the 32-byte Ed25519 public key>" }`.
#[derive(serde::Deserialize)]
pub(super) struct UpdateKeyJson {
    #[serde(default)]
    pub(super) id:  String,
    pub(super) key: String,
}

/// The keys of an `updater.publicKeys` list, parsed. A key that does not parse is an error naming it (and nothing is trusted from a list
/// with a bad key: a half-read list could leave an app trusting fewer keys than it meant to, or the wrong ones).
pub(super) fn parse_update_keys(list: &[UpdateKeyJson]) -> Result<Vec<glyx_verify::AppKey>, String> {
    let mut out = Vec::with_capacity(list.len());
    for (i, entry) in list.iter().enumerate() {
        let id = if entry.id.trim().is_empty() { format!("key{}", i + 1) } else { entry.id.trim().to_string() };
        let key = glyx_verify::parse_public_key(&entry.key).map_err(|e| format!("updater.publicKeys[{i}] ({id}): {e}"))?;
        if out.iter().any(|k: &glyx_verify::AppKey| k.key == key) {
            return Err(format!("updater.publicKeys[{i}] ({id}) repeats an earlier key"));
        }
        out.push(glyx_verify::AppKey { id, key });
    }
    Ok(out)
}

/// Register the keys an app trusts for its own updates, from its config (`updater.publicKeys`). Called once, early, by the host: the runner
/// does it before it checks a staged update. Nothing in JavaScript can call this, and the first call wins, so a key cannot be added or
/// swapped later. With no keys declared the app's updates are checked against Glyx's built-in key (as before); a list with a key that does
/// not parse registers nothing and logs why, so the updater stays on the built-in key rather than half-trusting the list.
pub fn trust_update_keys_from_config(config_json: Option<&str>) {
    let json = match config_json {
        Some(j) => j.to_string(),
        None => read_config_json().unwrap_or_default(),
    };
    #[derive(serde::Deserialize)]
    struct OnlyUpdater { updater: Option<UpdaterCfgJson> }
    let Ok(parsed) = serde_json::from_str::<OnlyUpdater>(&json) else { return };
    let Some(updater) = parsed.updater else { return };
    if updater.public_keys.is_empty() { return; }
    match parse_update_keys(&updater.public_keys) {
        Ok(keys) => {
            let count = keys.len();
            if glyx_verify::set_app_update_keys(keys) {
                log::info!("[updater] updates are verified with the app's own key{} from updater.publicKeys", if count == 1 { "" } else { "s" });
            }
        }
        Err(e) => log::error!("[updater] {e} - none of updater.publicKeys is trusted, so updates are checked against Glyx's built-in key and an update signed with yours will be refused"),
    }
}

/// A single JS plugin entry from `glyx.config.json`.
#[derive(serde::Deserialize, Default)]
pub(super) struct PluginConfigJson {
    pub(super) entry: String,
    pub(super) name:  Option<String>,
    #[serde(default)]
    pub(super) capabilities: Vec<String>,
}

#[derive(serde::Deserialize, Default)]
pub(super) struct GlyxConfigFile {
    pub(super) version:      Option<String>,
    pub(super) window:       Option<WindowCfgJson>,
    pub(super) capabilities: Option<Capabilities>,
    pub(super) icon:         Option<String>,
    pub(super) splash:       Option<SplashCfgJson>,
    #[serde(default)]
    pub(super) plugins:      Vec<PluginConfigJson>,
    pub(super) canvas:       Option<CanvasCfgJson>,
    /// ICU locale set for `Intl.*` / `.toLocaleString()`. Defaults to `["en"]`
    /// when omitted or empty.
    #[serde(default)]
    pub(super) locales:      Option<Vec<String>>,
    pub(super) updater:      Option<UpdaterCfgJson>,
    /// Font files the app ships: `"assets/fonts/Inter.ttf"` or `{ "src": "assets/fonts/Inter.ttf", "family": "Brand" }`.
    #[serde(default)]
    pub(super) fonts:        Vec<FontCfgJson>,
    /// The app's say over its runtime settings (see `SettingsCfgJson`).
    pub(super) settings:     Option<SettingsCfgJson>,
}

/// `settings` in `glyx.config`: the app developer decides who may change the runtime's settings while the app runs.
#[derive(serde::Deserialize, Default)]
pub(super) struct SettingsCfgJson {
    /// Let the app's JavaScript change the few settings marked for apps (`settings.set`). Off by default: JavaScript can read settings
    /// but not change them. Developer-only settings stay out of its reach either way.
    #[serde(rename = "allowJsChanges")]
    pub(super) allow_js_changes: Option<bool>,
    /// Settings (by name) locked against every runtime change, DevTools included.
    #[serde(default)]
    pub(super) lock: Vec<String>,
}

/// Apply the `settings` block to a registry; unknown names in `lock` are reported, not fatal.
pub(super) fn apply_settings_config(cfg: &SettingsCfgJson, settings: &glyx_settings::Settings) {
    settings.allow_app_changes(cfg.allow_js_changes.unwrap_or(false));
    if !cfg.lock.is_empty() {
        let names: Vec<&str> = cfg.lock.iter().map(String::as_str).collect();
        for unknown in settings.lock(&names) {
            log::warn!("[glyx] config settings.lock: {unknown:?} is not a setting");
        }
    }
}

/// One entry of the `fonts` list: a path, or an object with a `src` path and an optional `family` name to register it under.
#[derive(serde::Deserialize)]
#[serde(untagged)]
pub(super) enum FontCfgJson {
    Path(String),
    Object { src: String, family: Option<String> },
}

/// Where a font file named in the config is: as given when absolute; otherwise beside the running binary (a packaged app, where
/// `glyx build` puts the files), else relative to the working directory (`glyx dev`, run from the project).
pub(super) fn resolve_font_path(p: &str) -> std::path::PathBuf {
    let path = std::path::PathBuf::from(p);
    if path.is_absolute() { return path; }
    if let Some(beside) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(&path))) {
        if beside.exists() { return beside; }
    }
    path
}

/// Canvas2D transport settings from `glyx.config.json`.
#[derive(serde::Deserialize, Default)]
pub(super) struct CanvasCfgJson {
    pub(super) protocol:  Option<String>,
    #[serde(rename = "bufferKB")]
    pub(super) buffer_kb: Option<u32>,
}

/// Window settings from `glyx.config.json`.
#[derive(serde::Deserialize)]
pub(super) struct WindowCfgJson {
    pub(super) title:        Option<String>,
    pub(super) width:        Option<u32>,
    pub(super) height:       Option<u32>,
    #[serde(rename = "startupMode")]
    pub(super) startup_mode: Option<String>,
    pub(super) decorations:  Option<bool>,
    pub(super) resizable:    Option<bool>,
    pub(super) background:   Option<String>,
    #[serde(rename = "renderMode")]
    pub(super) render_mode:  Option<String>,
    #[serde(rename = "maxJsHeapMb")]
    pub(super) max_js_heap_mb: Option<u32>,
    #[serde(rename = "labelCacheEntries")]
    pub(super) label_cache_entries: Option<u32>,
    #[serde(rename = "canvasCacheMb")]
    pub(super) canvas_cache_mb: Option<u32>,
    #[serde(rename = "maxFps")]
    pub(super) max_fps: Option<u32>,
    /// `"physical"` (default) or `"logical"`: whether sizes (the window's, layout, pointer positions) are physical pixels or logical
    /// ones that the framework scales to the display.
    pub(super) units: Option<String>,
    /// When true, `glyxWindow.create` with a title matching an open window
    /// focuses that window instead of opening a twin.  Per-call
    /// `allowDuplicate: true` or an explicit `key` override this.
    #[serde(rename = "preventDuplicateWindows")]
    pub(super) prevent_duplicate_windows: Option<bool>,
}

// ── Functions ─────────────────────────────────────────────────────────────────

/// Read the project config as a JSON string.
pub(super) fn read_config_json() -> Option<String> {
    // 1. Embedded at build time (snapshot / prod runner with appended payload).
    if let Some(embedded) = super::EMBEDDED_CONFIG {
        return Some(embedded.to_string());
    }

    // 2. Pre-resolved by the CLI and passed via env var — avoids the runner
    //    needing to re-run the config script itself.
    //    glyx-cli resolves glyx.config.ts using the detected package manager
    //    and sets this before spawning the runner.
    if let Ok(json) = std::env::var("GLYX_CONFIG_JSON") {
        let trimmed = json.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }

    // 3. Fallback: execute glyx.config.ts directly (standalone / native projects
    //    where the runner is launched without the CLI, e.g. cargo run). Runs
    //    with the shared bundler: esbuild + Node, or Bun if that is what the
    //    machine has (so Bun is not required).
    if std::path::Path::new("glyx.config.ts").exists() {
        match glyx_bundler::Bundler::auto().and_then(|b| b.eval_config("glyx.config.ts")) {
            Ok(json) if !json.trim().is_empty() => return Some(json.trim().to_string()),
            Ok(_) => log::warn!("[config] glyx.config.ts printed nothing"),
            Err(e) => log::warn!("[config] could not run glyx.config.ts: {e}"),
        }
    }

    // 4. Plain JSON config (no TypeScript, no bundler needed).
    std::fs::read_to_string(app_file("glyx.config.json")?).ok()
}

/// Where a packaged app's file `rel` lives: the working directory (dev, or
/// launched from its folder), else next to the executable, else (macOS
/// `.app`) its `Resources` folder. A packaged app can be launched from
/// anywhere, e.g. Finder starts apps in `/`.
pub(super) fn app_file(rel: &str) -> Option<std::path::PathBuf> {
    let direct = std::path::PathBuf::from(rel);
    if direct.exists() { return Some(direct); }
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    [exe_dir.join(rel), exe_dir.join("..").join("Resources").join(rel)]
        .into_iter().find(|p| p.exists())
}

/// Wrap a `--format cjs` bundle (which ends in `module.exports = ...`)
/// in a standard browserify-style shim so its exports land on
/// `globalThis.<global_name>` — the shape every plugin consumer expects.
/// Shared by the initial load path (`bundle_plugin`) and the dev-mode
/// rebuild path (`dev_mode.rs`), which both bundle plugins the same way.
pub(super) fn wrap_cjs_as_global(cjs: &str, global_name: &str) -> String {
    format!(
        "globalThis.{global_name} = (function() {{\n\
         \x20\x20var module = {{ exports: {{}} }};\n\
         \x20\x20var exports = module.exports;\n\
         {cjs}\n\
         \x20\x20return module.exports;\n\
         }})();"
    )
}

/// Bundle a plugin entry as CommonJS (`module.exports = …`) with the shared
/// bundler: esbuild, or Bun when that is all the machine has. The result is
/// wrapped by [`wrap_cjs_as_global`], which exposes its exports on a global
/// (an anonymous IIFE would discard them).
pub(super) fn bundle_plugin_cjs(entry: &str, safe_name: &str) -> Result<String, String> {
    let tmp_out = std::env::temp_dir().join(format!("glyx_plugin_{safe_name}.js"));
    let bundler = glyx_bundler::Bundler::auto()?;
    let mut spec = glyx_bundler::BundleSpec::app(entry, tmp_out.to_string_lossy());
    spec.format = glyx_bundler::Format::Cjs;
    bundler.bundle(&spec)?;
    let cjs = std::fs::read_to_string(&tmp_out)
        .map_err(|e| format!("could not read the bundle for '{entry}': {e}"));
    let _ = std::fs::remove_file(&tmp_out);
    cjs
}

/// Bundle a single plugin entry and wrap it onto `globalThis.__glyx_plugin_<name>`.
pub(super) fn bundle_plugin(entry: &str, safe_name: &str) -> Option<String> {
    let global_name = format!("__glyx_plugin_{safe_name}");
    match bundle_plugin_cjs(entry, safe_name) {
        Ok(cjs) => {
            log::info!("[plugins] bundled '{entry}' → {global_name}");
            Some(wrap_cjs_as_global(&cjs, &global_name))
        }
        Err(e) => {
            log::error!("[plugins] could not bundle '{entry}': {e}");
            None
        }
    }
}

/// All valid capability field names from `glyx_security::Capabilities`.
fn is_valid_cap_name(cap: &str) -> bool {
    Capabilities::is_valid_name(cap)
}

/// Returns true if the app's capabilities include the named capability.
fn app_has_cap(caps: &glyx_security::Capabilities, cap: &str) -> bool {
    caps.has_named(cap)
}

/// Pure validation for one `plugins` entry — decides whether it should be
/// loaded at all, before any bundling I/O happens (bundling shells out to
/// `bun`, which isn't available/wanted in unit tests). Returns the
/// sanitized "safe" name (used for the global var name / logging) on
/// success, or `None` if the plugin should be skipped: empty `entry`,
/// an unknown capability name, or a capability the app hasn't enabled.
fn validate_plugin_entry(p: &PluginConfigJson, index: usize, app_caps: Option<&Capabilities>) -> Option<String> {
    if p.entry.is_empty() { return None; }
    let safe = p.name.as_deref()
        .map(|n| n.replace(|c: char| !c.is_alphanumeric() && c != '_', "_"))
        .unwrap_or_else(|| format!("plugin{index}"));

    let declared_caps = &p.capabilities;
    for cap in declared_caps {
        if !is_valid_cap_name(cap) {
            log::error!(
                "[plugins] plugin '{}' declares unknown capability '{}'. \
                 Valid names: fs, network, env, db, dialog, clipboard, notification, \
                 battery, usb, shell, mdns, system, power, storage, gamepads, \
                 globalShortcuts, credentials, audio, ai, camera, microphone, \
                 hid, updater, video, crash, deeplink, webview",
                safe, cap
            );
            return None;
        }
        if let Some(caps) = app_caps {
            if !app_has_cap(caps, cap) {
                log::error!(
                    "[plugins] plugin '{}' declares capability '{}' \
                     but the app does not enable it in glyx.config.json. \
                     Add it to 'capabilities' or remove it from the plugin declaration.",
                    safe, cap
                );
                return None;
            }
        }
    }
    if !declared_caps.is_empty() {
        log::info!("[plugins] '{}' granted capabilities: {}", safe, declared_caps.join(", "));
    }
    Some(safe)
}

/// Map the `renderMode` config string to a `RenderMode`.
pub(super) fn parse_render_mode(s: &str) -> RenderMode {
    match s {
        "cpu"      => RenderMode::Cpu,
        "skia"     => RenderMode::TinySkia,
        "direct2d" => RenderMode::Direct2D,
        "auto"     => RenderMode::Auto,
        _          => RenderMode::Gpu,
    }
}

/// `window.units`: `"logical"` makes sizes logical pixels (scaled to the display); anything else, or nothing, keeps physical pixels.
pub(super) fn parse_units(s: Option<&str>) -> bool {
    match s {
        Some("logical") => true,
        Some("physical") | None => false,
        Some(other) => {
            log::warn!("window.units: {other:?} is not 'physical' or 'logical'; using physical pixels");
            false
        }
    }
}

/// `GLYX_SCALE_FACTOR=2`: pretend the display has this scale (0.5 to 8), to try a 2x or 1.5x layout on a 1x screen. Only used with
/// `window.units: 'logical'`.
pub(super) fn scale_override_from_env() -> Option<f64> {
    parse_scale_override(std::env::var("GLYX_SCALE_FACTOR").ok().as_deref())
}

pub(super) fn parse_scale_override(v: Option<&str>) -> Option<f64> {
    let f: f64 = v?.trim().parse().ok()?;
    (f.is_finite() && (0.5..=8.0).contains(&f)).then_some(f)
}

/// An x86-64 Mac: its discrete GPUs are AMD ones on a Metal driver that no longer gets fixes.
pub(super) const INTEL_MAC: bool = cfg!(all(target_os = "macos", target_arch = "x86_64"));

/// What `Auto` picks for a discrete GPU: Vello, except on an Intel Mac. There Vello froze whole apps within seconds (reported on a
/// Radeon Pro 5300M, macOS 26: the main thread waited for a command buffer that never completed). An explicit `renderMode: 'gpu'`
/// still gets Vello.
pub(super) fn auto_for_discrete(intel_mac: bool) -> BackendKind {
    if intel_mac { BackendKind::TinySkia } else { BackendKind::Vello { use_cpu: false } }
}

/// Resolve the configured render mode + detected GPU tier to a concrete backend.
///
/// `RenderMode::Direct2D` is never selected by `Auto` — it's Windows-only and
/// experimental, so it must be requested explicitly via `renderMode: 'direct2d'`.
/// On non-Windows targets that explicit request falls back to TinySkia with a
/// warning rather than failing, since Direct2D isn't a real option there.
pub(super) fn resolve_backend(mode: RenderMode, tier: GpuTier, force_cpu: bool) -> BackendKind {
    match mode {
        RenderMode::Auto => {
            let tier = if force_cpu { GpuTier::None } else { tier };
            match tier {
                GpuTier::None | GpuTier::Integrated => BackendKind::TinySkia,
                GpuTier::DiscreteIntel | GpuTier::Discrete => auto_for_discrete(INTEL_MAC),
            }
        }
        RenderMode::Cpu      => BackendKind::Vello { use_cpu: true },
        RenderMode::Gpu      => BackendKind::Vello { use_cpu: force_cpu },
        RenderMode::TinySkia => BackendKind::TinySkia,
        RenderMode::Direct2D => {
            #[cfg(target_os = "windows")]
            { BackendKind::Direct2D }
            #[cfg(not(target_os = "windows"))]
            {
                log::warn!(
                    "[glyx] renderMode='direct2d' requested but Direct2D is Windows-only \
                     — falling back to TinySkia."
                );
                BackendKind::TinySkia
            }
        }
    }
}

/// Parse a glyx config JSON string, apply window overrides, and return capabilities + plugins.
pub(super) fn apply_config_json(json: &str, cfg: &mut WindowConfig) -> (Capabilities, Vec<JsPlugin>) {
    let file: Option<GlyxConfigFile> = serde_json::from_str::<GlyxConfigFile>(json)
        .map_err(|e| { log::error!("glyx config parse error: {e}"); e })
        .ok();

    // Who may change settings at run time (the registry is the process's own, so only a config that has a `settings` block touches it).
    if let Some(block) = file.as_ref().and_then(|f| f.settings.as_ref()) {
        apply_settings_config(block, glyx_settings::global());
    }

    // Shipped fonts, before any text system is made (each registers them when it starts).
    if let Some(f) = file.as_ref().filter(|f| !f.fonts.is_empty()) {
        glyx_text::set_app_fonts(f.fonts.iter().map(|e| match e {
            FontCfgJson::Path(p) => (resolve_font_path(p), None),
            FontCfgJson::Object { src, family } => (resolve_font_path(src), family.clone().filter(|f| !f.trim().is_empty())),
        }).collect());
    }

    if let Some(w) = file.as_ref().and_then(|f| f.window.as_ref()) {
        if let Some(t) = &w.title { cfg.title = t.clone(); }
        if let Some(d) = w.decorations { cfg.decorations = d; }
        if let Some(r) = w.resizable   { cfg.resizable   = r; }
        if let Some(bg) = w.background.as_deref().and_then(parse_hex_color) {
            cfg.background_color = bg;
        }

        cfg.startup_mode = match w.startup_mode.as_deref() {
            Some("fullscreen") => StartupMode::Fullscreen,
            Some("maximized")  => StartupMode::Maximized,
            None if w.width.is_none() && w.height.is_none() => StartupMode::Maximized,
            _ => {
                if let Some(wd) = w.width  { cfg.width  = wd; }
                if let Some(ht) = w.height { cfg.height = ht; }
                StartupMode::Windowed
            }
        };

        if let Some(rm) = w.render_mode.as_deref() {
            cfg.render_mode = parse_render_mode(rm);
        }

        if let Some(mb) = w.max_js_heap_mb {
            cfg.max_js_heap_mb = Some(mb.clamp(16, 512));
        }

        if let Some(n) = w.label_cache_entries {
            cfg.label_cache_entries = Some(n.clamp(crate::label_cache::MIN_ENTRIES as u32, crate::label_cache::MAX_ENTRIES as u32));
        }

        if let Some(mb) = w.canvas_cache_mb {
            cfg.canvas_cache_mb = Some(mb.min(256));
        }

        if let Some(fps) = w.max_fps {
            cfg.max_fps = Some(fps.clamp(15, 500));
        }

        if let Some(on) = w.prevent_duplicate_windows {
            glyx_runtime::set_prevent_duplicate_windows(on);
        }

        cfg.logical_units = parse_units(w.units.as_deref());
        cfg.scale_override = if cfg.logical_units { scale_override_from_env() } else { None };

        // ICU locale set for Intl.* / toLocaleString(). Keep the default (en)
        // unless the app explicitly lists one or more non-empty locales.
        if let Some(l) = file.as_ref().and_then(|f| f.locales.as_ref()) {
            if !l.is_empty() && l.iter().any(|s| !s.is_empty()) {
                cfg.locales = l.iter().filter(|s| !s.is_empty()).cloned().collect();
            }
        }
    }

    if let Some(c) = file.as_ref().and_then(|f| f.canvas.as_ref()) {
        cfg.canvas_protocol = match c.protocol.as_deref() {
            Some("json") => "json".into(),
            _            => "binary".into(),
        };
        cfg.canvas_buffer_kb = c.buffer_kb.map(|kb| kb.clamp(16, 4096));
    }

    if let Some(icon_path) = file.as_ref().and_then(|f| f.icon.as_ref()) {
        cfg.icon_rgba = load_icon_png(icon_path);
    } else {
        cfg.icon_rgba = load_icon_from_bytes(DEFAULT_ICON_BYTES);
    }
    // The tray uses the same icon when an app creates one without pixels of its own.
    if let Some((rgba, w, h)) = &cfg.icon_rgba {
        glyx_runtime::set_app_icon(rgba.clone(), *w, *h);
    }

    let app_caps = file.as_ref().and_then(|f| f.capabilities.as_ref());

    let plugins = file.as_ref().map(|f| {
        f.plugins.iter().enumerate().filter_map(|(i, p)| {
            let safe = validate_plugin_entry(p, i, app_caps)?;
            let global_name = format!("__glyx_plugin_{safe}");

            // Hard-fail if bundling fails — a missing plugin is a startup error.
            let bundled_js = match bundle_plugin(&p.entry, &safe) {
                Some(js) => js,
                None => {
                    log::error!(
                        "[plugins] FATAL: failed to bundle plugin '{}' from '{}'. \
                         Ensure bun is on PATH and the entry file exists.",
                        safe, p.entry
                    );
                    return None;
                }
            };

            Some(JsPlugin {
                prefix: p.name.clone(),
                bundled_js,
                global_name,
                capabilities: p.capabilities.clone(),
                entry: Some(p.entry.clone()),
            })
        }).collect::<Vec<_>>()
    }).unwrap_or_default();

    let version = file.as_ref()
        .and_then(|f| f.version.as_ref())
        .cloned()
        .unwrap_or_else(|| "0.0.0".to_string());
    glyx_security::init_version(version);

    if let Some(u) = file.as_ref().and_then(|f| f.updater.as_ref()) {
        // Hosts other than the runner register the app's update keys here (the runner already did, before the staged update check).
        trust_update_keys_from_config(Some(json));
        glyx_security::init_update_origin(glyx_security::UpdateOrigin {
            owner:    u.owner.clone(),
            repo:     u.repo.clone(),
            bin_name: u.bin_name.clone(),
        });
    }

    let caps = file.and_then(|f| f.capabilities).unwrap_or_default();
    (caps, plugins)
}

/// Decode a PNG at `path` to raw RGBA bytes for use as a winit window icon.
pub(super) fn load_icon_png(path: &str) -> Option<(Vec<u8>, u32, u32)> {
    match image::open(path) {
        Ok(img) => {
            let rgba = img.into_rgba8();
            let (w, h) = rgba.dimensions();
            log::info!("[icon] loaded {path} ({w}×{h})");
            Some((rgba.into_raw(), w, h))
        }
        Err(e) => {
            log::warn!("[icon] failed to load '{path}': {e}");
            None
        }
    }
}

/// Decode PNG bytes to RGBA for a winit window icon.
pub(super) fn load_icon_from_bytes(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    use image::ImageReader;
    use std::io::Cursor;
    match ImageReader::new(Cursor::new(bytes)).with_guessed_format() {
        Ok(reader) => match reader.decode() {
            Ok(img) => {
                let rgba = img.into_rgba8();
                let (w, h) = rgba.dimensions();
                Some((rgba.into_raw(), w, h))
            }
            Err(_) => None,
        },
        Err(_) => None,
    }
}

/// Default Glyx icon embedded in all builds.
pub(super) static DEFAULT_ICON_BYTES: &[u8] = include_bytes!("../../../assets/glyx.png");

/// Return the platform-specific directory for Glyx crash dumps.
pub(super) fn crash_reports_dir() -> std::path::PathBuf {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    home.join(".glyx").join("crashes")
}

/// Install a Rust panic hook that writes a JSON crash dump to `~/.glyx/crashes/`.
pub(super) fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let dir = crash_reports_dir();
        let _ = std::fs::create_dir_all(&dir);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let message: &str = info.payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(|s| s.as_str()))
            .unwrap_or("unknown panic");
        let file = info.location().map(|l| l.file()).unwrap_or("unknown");
        let line = info.location().map(|l| l.line()).unwrap_or(0);
        let json = format!(
            "{{\"type\":\"rust_panic\",\"timestamp\":{},\"message\":{},\"file\":{},\"line\":{}}}",
            ts,
            serde_json::to_string(message).unwrap_or_else(|_| "\"\"".to_string()),
            serde_json::to_string(file).unwrap_or_else(|_| "\"\"".to_string()),
            line,
        );
        let path = dir.join(format!("rust_{}.json", ts));
        let _ = std::fs::write(&path, json.as_bytes());
        log::error!("[crash] Rust panic: {message} at {file}:{line}");
    }));
}

/// Parse a `"#rrggbb"` or `"#rrggbbaa"` hex color string to RGBA bytes.
pub(super) fn parse_hex_color(s: &str) -> Option<[u8; 4]> {
    let s = s.trim_start_matches('#');
    let parse = |h: &str| u8::from_str_radix(h, 16).ok();
    match s.len() {
        6 => Some([parse(&s[0..2])?, parse(&s[2..4])?, parse(&s[4..6])?, 255]),
        8 => Some([parse(&s[0..2])?, parse(&s[2..4])?, parse(&s[4..6])?, parse(&s[6..8])?]),
        _ => None,
    }
}

/// Decode an animated GIF into one `SplashFrame` per GIF frame, each
/// carrying that frame's own delay straight from the file.
fn decode_gif_frames(path: &str) -> image::ImageResult<Vec<SplashFrame>> {
    use image::AnimationDecoder;
    let file = std::fs::File::open(path).map_err(image::ImageError::IoError)?;
    let reader = std::io::BufReader::new(file);
    let decoder = image::codecs::gif::GifDecoder::new(reader)?;
    let raw_frames = decoder.into_frames().collect_frames()?;
    Ok(raw_frames.into_iter().map(|f| {
        let delay = Duration::from(f.delay());
        let rgba = f.into_buffer();
        let (w, h) = rgba.dimensions();
        SplashFrame {
            image: peniko::ImageData {
                data: peniko::Blob::from(rgba.into_raw()),
                format: peniko::ImageFormat::Rgba8,
                alpha_type: peniko::ImageAlphaType::Alpha,
                width: w, height: h,
            },
            delay,
        }
    }).collect())
}

/// Decode a single static image (PNG/JPEG/WebP/BMP) into one `SplashFrame`
/// with a zero delay — the "static" case is just a one-element animation.
fn decode_static_frame(path: &str) -> image::ImageResult<Vec<SplashFrame>> {
    let rgba = image::open(path)?.into_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(vec![SplashFrame {
        image: peniko::ImageData {
            data: peniko::Blob::from(rgba.into_raw()),
            format: peniko::ImageFormat::Rgba8,
            alpha_type: peniko::ImageAlphaType::Alpha,
            width: w, height: h,
        },
        delay: Duration::ZERO,
    }])
}

/// Build a `SplashState` from the `"splash"` section of `glyx.config.json`.
pub(super) fn load_splash_state() -> Option<SplashState> {
    let json = read_config_json()?;
    let file: GlyxConfigFile = serde_json::from_str(&json).ok()?;
    let cfg = file.splash?;
    let now = Instant::now();
    let min_ms = cfg.minimum_ms;
    let min_until = now + Duration::from_millis(min_ms);
    // Safety net for apps that never call `hideSplash()` at all — NOT the
    // primary dismissal mechanism (that's still `hideSplash()`, which wins
    // immediately whenever it's actually called; see `SplashState::is_visible`).
    // A few seconds, not the old flat 30s: forgetting the call should be a
    // minor annoyance, not a stuck half-minute splash.
    const FORGOT_TO_HIDE_MS: u64 = 4_000;
    let auto_hide_at = now + Duration::from_millis(min_ms.max(FORGOT_TO_HIDE_MS));

    let background = cfg.background.as_deref()
        .and_then(parse_hex_color)
        .unwrap_or([0, 0, 0, 255]);

    let frames = cfg.image.as_ref().map(|path| {
        let is_gif = path.rsplit('.').next()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gif"));
        let result = if is_gif { decode_gif_frames(path) } else { decode_static_frame(path) };
        match result {
            Ok(f) => f,
            Err(e) => { log::warn!("[splash] failed to load '{path}': {e}"); Vec::new() }
        }
    }).unwrap_or_default();

    let image_scale = cfg.image_scale.unwrap_or(0.5).clamp(0.05, 1.0);
    Some(SplashState {
        frames, current_frame: 0, last_advance: now,
        image_scale, background, min_until, auto_hide_at, hidden: false,
    })
}

/// Calculate a sensible V8 max-heap cap from the JS bundle size.
///
/// Dev mode gets three times the headroom and a 128 MB floor: a hot reload evaluates the new bundle
/// in the same isolate while the old app's React tree and data are still alive, so the live heap
/// briefly doubles (a 5000-row table's data alone overflowed the old 32 MB floor on reload).
/// Prod floor is 128 MB. What an app holds has little to do with the size of its bundle: at the former
/// floor of 24 MB, a 0.2 MB app that mounted a list of 2,500 rows was killed by V8 ("JavaScript out of
/// memory", which cannot be caught). It is a limit, not a reservation: the heap starts at 2 MB and only
/// grows with what the app keeps.
///
/// V8-only — QuickJS has no isolate-heap-limit equivalent wired up yet.
#[cfg(feature = "v8")]
pub(super) fn calc_heap_mb(bundle_bytes: usize, is_dev: bool) -> usize {
    const MB: usize = 1024 * 1024;
    let by_bundle = (bundle_bytes * 12) / MB;
    if is_dev { (by_bundle.clamp(24, 256) * 3).clamp(128, 512) } else { by_bundle.clamp(128, 256) }
}

/// Load the Glyx config from the current working directory.
pub(super) fn load_glyx_config(cfg: &mut WindowConfig) -> (Capabilities, Vec<JsPlugin>) {
    let json = match read_config_json() {
        Some(j) => j,
        None => {
            log::warn!(
                "glyx-security: no glyx.config.ts / glyx.config.json found or no capabilities declared \
                 — all capabilities default to OFF"
            );
            return (Capabilities::default(), vec![]);
        }
    };

    let (caps, plugins) = apply_config_json(&json, cfg);

    if caps.can_read_fs() || caps.db || caps.network.is_some() {
        log::info!(
            "glyx-security: capabilities loaded (fs_read={}, db={}, network_hosts={})",
            caps.can_read_fs(),
            caps.db,
            caps.network.as_ref().map(|n| n.allow.len()).unwrap_or(0),
        );
    } else {
        log::warn!(
            "glyx-security: no glyx.config.ts / glyx.config.json found or no capabilities declared \
             — all capabilities default to OFF"
        );
    }

    (caps, plugins)
}

/// Read `dev.output` from glyx.config.json and return its file contents.
pub(super) fn read_output_js() -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Cfg { dev: Option<DevSection> }
    #[derive(serde::Deserialize)]
    struct DevSection { output: Option<String> }

    let cfg: Cfg = serde_json::from_str(&read_config_json()?).ok()?;
    let output = cfg.dev?.output.unwrap_or_else(|| "js/dist/app.js".to_string());
    let Some(path) = app_file(&output) else {
        log::warn!("Could not find the JS bundle {output} (looked in the working directory and next to the executable)");
        return None;
    };
    match std::fs::read_to_string(&path) {
        Ok(js) => { log::info!("Loaded JS from {}", path.display()); Some(js) }
        Err(e) => { log::warn!("Could not read JS from {}: {}", path.display(), e); None }
    }
}

/// Build a DevModeConfig from glyx.config.json's `dev` section.
pub(super) fn build_dev_mode_config() -> Option<DevModeConfig> {
    #[derive(serde::Deserialize)]
    struct Cfg { dev: Option<DevSection> }
    #[derive(serde::Deserialize)]
    struct DevSection {
        entry:  Option<String>,
        output: Option<String>,
        watch:  Option<Vec<String>>,
    }

    let src = read_config_json()?;
    let cfg: Cfg = serde_json::from_str(&src).ok()?;
    let dev = cfg.dev?;
    let entry  = dev.entry?;
    let output = dev.output.unwrap_or_else(|| "dist/app.js".to_string());
    let watch  = dev.watch.unwrap_or_else(|| vec!["src".into()]);

    Some(DevModeConfig {
        project_root: PathBuf::from("."),
        entry_jsx:    PathBuf::from(&entry),
        output_js:    PathBuf::from(&output),
        watch_paths:  watch.iter().map(PathBuf::from).collect(),
    })
}

pub(super) fn embedded_snapshot_blob() -> Option<Vec<u8>> {
    super::EMBEDDED_SNAPSHOT.map(|blob| blob.to_vec())
}

/// Return the app JS embedded at build time via `GLYX_APP_JS` env var, if present.
pub(super) fn embedded_app_js() -> Option<String> {
    super::EMBEDDED_APP_JS.map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn window_units_default_to_physical() {
        assert!(!parse_units(None));
        assert!(!parse_units(Some("physical")));
        assert!(!parse_units(Some("pixels")));
        assert!(parse_units(Some("logical")));
    }

    #[test]
    fn the_scale_override_is_a_sane_number() {
        assert_eq!(parse_scale_override(None), None);
        assert_eq!(parse_scale_override(Some("2")), Some(2.0));
        assert_eq!(parse_scale_override(Some(" 1.75 ")), Some(1.75));
        for bad in ["", "0", "-1", "9", "abc", "NaN", "inf"] {
            assert_eq!(parse_scale_override(Some(bad)), None, "{bad}");
        }
    }

    use super::*;

    fn plugin(entry: &str, name: Option<&str>, caps: &[&str]) -> PluginConfigJson {
        PluginConfigJson {
            entry: entry.to_string(),
            name: name.map(String::from),
            capabilities: caps.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn app_caps_with(json: &str) -> Capabilities {
        serde_json::from_str(json).expect("test capabilities JSON should parse")
    }

    #[test]
    fn empty_entry_is_skipped() {
        let p = plugin("", Some("foo"), &[]);
        assert_eq!(validate_plugin_entry(&p, 0, None), None);
    }

    #[test]
    fn unknown_capability_name_is_rejected() {
        let p = plugin("src/plugins/foo.plugin.js", Some("foo"), &["not_a_real_capability"]);
        let app_caps = app_caps_with(r#"{"fs":{"read":["**"]}}"#);
        assert_eq!(validate_plugin_entry(&p, 0, Some(&app_caps)), None);
    }

    #[test]
    fn capability_not_granted_by_app_is_rejected() {
        // Plugin declares "network", app only declares "fs" — must be rejected,
        // not silently loaded with more access than the app itself has.
        let p = plugin("src/plugins/foo.plugin.js", Some("foo"), &["network"]);
        let app_caps = app_caps_with(r#"{"fs":{"read":["**"]}}"#);
        assert_eq!(validate_plugin_entry(&p, 0, Some(&app_caps)), None);
    }

    #[test]
    fn capabilities_that_are_a_subset_of_the_apps_load_successfully() {
        let p = plugin("src/plugins/foo.plugin.js", Some("foo"), &["fs"]);
        let app_caps = app_caps_with(r#"{"fs":{"read":["**"]},"dialog":true}"#);
        assert_eq!(
            validate_plugin_entry(&p, 0, Some(&app_caps)),
            Some("foo".to_string()),
        );
    }

    #[test]
    fn plugin_with_no_declared_capabilities_loads_regardless_of_app_capabilities() {
        let p = plugin("src/plugins/foo.plugin.js", Some("foo"), &[]);
        // No app capabilities declared at all (`app_caps: None`, as happens
        // when glyx.config.json has no "capabilities" key) — a plugin that
        // doesn't ask for anything should still load.
        assert_eq!(validate_plugin_entry(&p, 0, None), Some("foo".to_string()));
    }

    #[test]
    fn name_is_sanitized_to_a_safe_identifier() {
        let p = plugin("src/plugins/foo.plugin.js", Some("my-plugin!"), &[]);
        assert_eq!(validate_plugin_entry(&p, 0, None), Some("my_plugin_".to_string()));
    }

    #[test]
    fn missing_name_falls_back_to_index_based_name() {
        let p = plugin("src/plugins/foo.plugin.js", None, &[]);
        assert_eq!(validate_plugin_entry(&p, 3, None), Some("plugin3".to_string()));
    }
}

#[cfg(test)]
mod update_key_tests {
    use super::*;

    fn entry(id: &str, key: &str) -> UpdateKeyJson {
        UpdateKeyJson { id: id.to_string(), key: key.to_string() }
    }

    fn hex_of(b: u8) -> String {
        std::iter::repeat(format!("{b:02x}")).take(32).collect()
    }

    #[test]
    fn keys_in_the_config_are_parsed_in_order_with_their_names() {
        let b64 = glyx_verify::encode_public_key(&[7u8; 32]);
        let keys = parse_update_keys(&[entry("main", &hex_of(1)), entry("backup", &b64)]).unwrap();
        assert_eq!(keys.len(), 2);
        assert_eq!((keys[0].id.as_str(), keys[0].key), ("main", [1u8; 32]));
        assert_eq!((keys[1].id.as_str(), keys[1].key), ("backup", [7u8; 32]));
    }

    #[test]
    fn a_key_without_a_name_gets_one_from_its_place() {
        let keys = parse_update_keys(&[entry("", &hex_of(1)), entry("  ", &hex_of(2))]).unwrap();
        assert_eq!((keys[0].id.as_str(), keys[1].id.as_str()), ("key1", "key2"));
    }

    #[test]
    fn a_bad_key_is_an_error_that_names_it_and_trusts_nothing_from_the_list() {
        let err = parse_update_keys(&[entry("main", &hex_of(1)), entry("backup", "not a key!!")]).unwrap_err();
        assert!(err.contains("updater.publicKeys[1]") && err.contains("backup"), "{err}");
        assert!(parse_update_keys(&[entry("main", "")]).unwrap_err().contains("empty"));
    }

    #[test]
    fn the_same_key_twice_is_refused() {
        let err = parse_update_keys(&[entry("a", &hex_of(1)), entry("b", &hex_of(1))]).unwrap_err();
        assert!(err.contains("repeats"), "{err}");
    }

    #[test]
    fn the_updater_block_reads_its_public_keys_and_an_old_config_without_them_still_parses() {
        let with: GlyxConfigFile = serde_json::from_str(r#"{"updater":{"owner":"o","repo":"r","binName":"b","publicKeys":[{"id":"main","key":"00"}]}}"#).unwrap();
        assert_eq!(with.updater.unwrap().public_keys.len(), 1);
        let without: GlyxConfigFile = serde_json::from_str(r#"{"updater":{"owner":"o","repo":"r","binName":"b"}}"#).unwrap();
        assert!(without.updater.unwrap().public_keys.is_empty());
    }
}
