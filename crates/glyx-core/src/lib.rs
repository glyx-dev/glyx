//! glyx-core — application lifecycle coordinator.
//!
//! Wires together every framework subsystem and runs the main event loop.
//!
//! ## Frame budget
//!
//! We use `ControlFlow::Wait` so the event loop sleeps when nothing changes.
//! A redraw is requested explicitly when:
//!   - the window first appears,
//!   - the window is resized,
//!   - a JS async completion arrives (driven by the runtime tick), or
//!   - any other state mutation occurs (mouse, keyboard, scroll).
//!
//! This keeps idle CPU usage near zero — important for battery life and for
//! not saturating the GPU on a static UI.
//!
//! ## Incremental layout (Week 14)
//!
//! `apply_scene_commands` tracks whether any *layout-affecting* prop changed
//! in an UpdateNode command.  Layout props are: width, height, flex,
//! flex_direction, justify_content, align_items, padding, gap, text, font_size.
//! Visual-only props (color, background, border, clip, scroll_offset_x/y) skip
//! the Taffy rebuild entirely, saving ~1 ms per hover/scroll frame.
//!
//! ## Recursive renderer (Week 14)
//!
//! The flat `build_render_order` loop has been replaced by `render_subtree`,
//! a depth-first recursive function that carries cumulative `scroll_x` /
//! `scroll_y` offsets.  ScrollView nodes push a Vello clip layer, apply their
//! `scroll_offset_x` / `scroll_offset_y` to all descendants, then pop the layer.
//!
//! ## Multi-line text / measure function (Week 15A)
//!
//! Text leaf nodes carry a `TextMeasureCtx` so Taffy can call a measure
//! closure during layout.  The closure shapes the text with Parley and
//! returns its natural (width, height).  If no explicit `height` prop is set,
//! Taffy uses the measured height — enabling dynamic multi-line text without
//! fixed height props in JS.
//!
//! ## ScrollView nested hit-test fix (Week 15A)
//!
//! After every layout pass, `update_scroll_positions` walks the JS tree and
//! writes *scroll-adjusted* Y values into the runtime layout cache.
//! JS hit-testing via `__glyx_getLayout` then returns the visually correct
//! position for Pressables inside scrolled containers.
//!
//! ## Text shaping
//!
//! `CachedLabel` holds a shaped result keyed by (text, font_size, max_width,
//! color).  Cache misses call Parley once; cache hits return instantly.

use mimalloc::MiMalloc;
#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

use std::path::PathBuf;
use std::sync::Arc;
use parking_lot::Mutex;
use std::time::{Duration, Instant};
use glyx_gpu::GpuContext;
use glyx_layout::{flex_column, LayoutTree, ResolvedLayout, TextMeasureCtx};
use glyx_renderer::{colors, peniko, AnyRenderer, AnyFrame, BackendKind, Scene};
use glyx_runtime::{
    new_ipc_bus,
    CanvasCmd, InputEvent, LengthValue, NodeProps, NodeType, SceneCommand,
    WindowController,
};
#[cfg(feature = "v8")]
use glyx_runtime::{init_v8, GlyxRuntime};

pub use glyx_runtime::GlyxExtension;
/// Re-exported so native `GlyxExtension` implementations (a generated
/// project's own `src/`) can `use glyx_core::BackendRegistryBuilder`
/// without needing `glyx-runtime` as a direct dependency — a native
/// project's Cargo.toml only depends on `glyx-core`/`glyx-shell`.
pub use glyx_runtime::BackendRegistryBuilder;
use glyx_security;
use glyx_media;
use glyx_shell::{ShellEvent, GlyxUserEvent};
use glyx_text::{TextLayout, TextSystem};
use glyx_layout::NodeId;

include!(concat!(env!("OUT_DIR"), "/embedded_snapshot.rs"));

/// Size (px) of the native fallback close control drawn top-right when a
/// `decorations: false` window's JS has never successfully rendered a scene
/// — see the `js_root.is_none()` branches in the render loop, `MouseInput`
/// handler, and keyboard handler below. Shared so the drawn hit-box and the
/// click hit-test always agree.
const CLOSE_BTN_SIZE: f64 = 32.0;

// ── JS plugin bundling ────────────────────────────────────────────────────────

pub use glyx_runtime::{JsPlugin, JsPlugins, CancellableTask};

pub use glyx_shell::ShellConfig as WindowConfig;
pub use glyx_shell::StartupMode;
pub use glyx_shell::RenderMode;
mod config;
mod label_cache;
mod canvas_paint;
mod canvas_export;
mod canvas_cache;
mod gpu_probe;
mod scroll_blit;
#[cfg(feature = "dev")]
mod error_overlay;
#[cfg(feature = "dev")]
mod source_map;
mod state;
mod units;
mod dev_mode;
#[cfg(feature = "dev")]
mod devtools;
#[cfg(feature = "dev")]
mod devtools_inspect;
#[cfg(feature = "dev")]
mod devtools_perf;
#[cfg(feature = "dev")]
mod devtools_layout;
#[cfg(feature = "dev")]
mod devtools_net;
#[cfg(feature = "dev")]
mod devtools_caps;
mod av_clock;
mod camera_record;
mod camera_feed;
mod scene;
mod canvas_damage;
mod damage_rects;
mod layout;
mod border;
mod render;
mod render_props;
mod motion;
mod soft_present;
#[cfg(target_os = "windows")]
mod d2d_present;
#[cfg(feature = "a11y")]
mod a11y;
mod focus;

use self::config::*;
use self::state::*;
#[cfg(feature = "dev")]
use self::dev_mode::*;
#[cfg(feature = "dev")]
use arboard;

use scene::{apply_scene_commands, update_dirty_from_layout, build_dirty_subtrees, reconcile_z_order, snapshot_resolved, tick_transitions, hit_test_solid, shrink_oversized_collections};
use focus::{focus_order, next_focus, sort_by_position};
use layout::{recompute_layout, update_scroll_positions, scroll_reveal_target};

/// Named-pipe path for single-instance IPC. Pipe names MUST start with
/// `\\.\pipe\` (two leading backslashes); a single one is an invalid path, so
/// creating the pipe failed (os error 123) and single-instance + deep-link
/// hand-off never worked on Windows.
#[cfg(target_os = "windows")]
fn windows_pipe_name(app_name: &str) -> String {
    format!(r"\\.\pipe\glyx-{app_name}")
}

// ── F1: Windows named-pipe DACL restricted to current user ───────────────────
//
// Creates a SECURITY_DESCRIPTOR with a DACL that grants GENERIC_ALL only to
// the current-user SID.  The raw pointer is passed to
// `ServerOptions::create_with_security_attributes_raw` so the OS rejects
// connections from any other local account.
//
// Memory: the security descriptor and SID are allocated by the Windows API
// via `ConvertStringSecurityDescriptorToSecurityDescriptorW` and must be
// freed with `LocalFree`.  We do this in a RAII guard.
#[cfg(target_os = "windows")]
mod pipe_dacl {
    use std::ptr;
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// RAII wrapper that frees a `LocalAlloc`-allocated security descriptor.
    pub struct SecurityDescriptorGuard {
        pub ptr: *mut c_void,
    }
    impl Drop for SecurityDescriptorGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                unsafe { LocalFree(self.ptr as *mut std::ffi::c_void); }
            }
        }
    }
    // SAFETY: the pointer is not aliased; we only hold it for Drop.
    unsafe impl Send for SecurityDescriptorGuard {}

    /// Build a SECURITY_DESCRIPTOR whose DACL grants GENERIC_ALL only to the
    /// current user's SID.  Returns `None` on any Win32 error (fail-open).
    pub fn current_user_only_sd() -> Option<SecurityDescriptorGuard> {
        unsafe {
            // 1. Open the process token.
            let mut token: HANDLE = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let _token_guard = HandleGuard(token);

            // 2. Query TOKEN_USER (variable-length structure).
            let mut needed: u32 = 0;
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
            if needed == 0 { return None; }
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token, TokenUser,
                buf.as_mut_ptr() as *mut c_void,
                needed, &mut needed,
            ) == 0 { return None; }
            let tu = &*(buf.as_ptr() as *const TOKEN_USER);
            let sid = tu.User.Sid; // *mut c_void

            // 3. Convert SID to its string form "S-1-5-21-...".
            let mut sid_str_ptr: *mut u16 = ptr::null_mut();
            if ConvertSidToStringSidW(sid, &mut sid_str_ptr) == 0 { return None; }
            let _sid_str_guard = WstrGuard(sid_str_ptr);
            let sid_str: String = {
                let mut len = 0usize;
                while *sid_str_ptr.add(len) != 0 { len += 1; }
                String::from_utf16_lossy(std::slice::from_raw_parts(sid_str_ptr, len))
            };

            // 4. SDDL: DACL granting GENERIC_ALL to this user only.
            //    (A;;GA;;;<SID>) = Allow, no inherit flags, GENERIC_ALL, object=none, inherit=none, SID.
            let sddl = format!("D:(A;;GA;;;{})", sid_str);
            let sddl_wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();

            // 5. Convert SDDL to a security descriptor (LocalAlloc'd).
            let mut sd_ptr: *mut c_void = ptr::null_mut();
            let mut sd_size: u32 = 0;
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_ptr(),
                SDDL_REVISION_1 as u32,
                &mut sd_ptr,
                &mut sd_size,
            ) == 0 { return None; }

            Some(SecurityDescriptorGuard { ptr: sd_ptr })
        }
    }

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) { unsafe { CloseHandle(self.0); } }
    }

    struct WstrGuard(*mut u16);
    impl Drop for WstrGuard {
        fn drop(&mut self) { unsafe { LocalFree(self.0 as *mut std::ffi::c_void); } }
    }
}
use render::{render_subtree, RenderCtx, compute_scrollbar_thumb};

/// Zero-allocation cache key for shaped text.
///
/// The text content is represented by a 64-bit hash rather than a heap-allocated
/// `String`, eliminating one (or two with `.clone()`) String allocations per
/// cache lookup — i.e. per text node per frame.
///
/// Hash collisions are astronomically unlikely for typical UI text and merely
/// produce a cache miss (re-shape), never a correctness bug.
#[derive(Hash, Eq, PartialEq)]
struct LabelKey {
    text_hash:       u64,
    font_size_bits:  u32,
    max_width_bits:  u32,
    bold:            bool,
    italic:          bool,
    line_height_bits: Option<u32>,
    /// `glyx_text::family_id` of the node's `fontFamily` (`0` = the default stack).
    family:          u16,
    // Color is intentionally NOT part of the key: CachedLabel stores only the
    // shaped layout, not color.  Color is applied at draw time via frame.draw_text,
    // so the same shaped result can be reused across all color variants of a string.
}

impl LabelKey {
    fn new(text: &str, font_size: f32, max_width: f32, bold: bool, italic: bool, line_height: Option<f32>) -> Self {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        Self {
            text_hash:      h.finish(),
            font_size_bits: font_size.to_bits(),
            max_width_bits: max_width.to_bits(),
            bold,
            italic,
            line_height_bits: line_height.map(f32::to_bits),
            family: 0,
        }
    }

    /// The same key for text in a font family from `glyx_text::family_id`.
    fn in_family(mut self, family: u16) -> Self {
        self.family = family;
        self
    }
}

// ── Public API ────────────────────────────────────────────────────────────────

pub use glyx_shell::startup_mark;
/// Register the keys an app trusts for its own updates (`updater.publicKeys`); see `config::trust_update_keys_from_config`.
pub use config::trust_update_keys_from_config;
/// The update safety net (an update that does not start is rolled back): see `glyx_runtime::update_guard`.
pub use glyx_runtime::update_guard;

/// At the very start of a launch: if this executable is an update that has not started in `update_guard::MAX_ATTEMPTS` launches, put the
/// previous executable back and start it. Answers `true` when it did (the caller must exit at once); anything else, including every
/// launch of an app that is not mid-update, answers `false` after one file check. `config_json` is the app's config (its `version` says
/// which release this is).
pub fn guard_update_on_start(config_json: Option<&str>) -> bool {
    let Some(dir) = update_guard::updates_dir() else { return false };
    if !dir.join("state.json").is_file() {
        return false;
    }
    let json = match config_json {
        Some(j) => j.to_string(),
        None => config::read_config_json().unwrap_or_default(),
    };
    let Some(version) = serde_json::from_str::<serde_json::Value>(&json).ok().and_then(|v| v.get("version").and_then(|x| x.as_str()).map(str::to_string)) else {
        return false;
    };
    let update_guard::BinaryLaunch::Restore { previous, version } = update_guard::binary_launch(&dir, &version) else { return false };
    let Ok(exe) = std::env::current_exe() else { return false };
    log::error!("[updater] version {version} did not start in {} launches: putting the previous version back", update_guard::MAX_ATTEMPTS);
    match update_guard::restore_binary(&exe, &previous) {
        Ok(()) => match std::process::Command::new(&exe).args(std::env::args_os().skip(1)).spawn() {
            Ok(_) => true,
            Err(e) => { log::error!("[updater] the previous version is back but did not start: {e}"); false }
        },
        Err(e) => { log::error!("[updater] could not put the previous version back: {e}"); false }
    }
}

/// Compiles an app's JS into the form this runner's engine can run without parsing it: QuickJS bytecode, or V8's code cache. `glyx build`
/// calls this through the runner it is about to embed the app in (`glyx-runner --glyx-compile-js`), so the result matches the engine exactly.
pub fn compile_app_js(source: &str, snapshot: Option<&[u8]>) -> Option<Result<Vec<u8>, String>> {
    #[cfg(feature = "quickjs")]
    { let _ = snapshot; return Some(glyx_runtime::quickjs_runtime::compile_script_to_bytecode(source, "app.js")); }
    #[cfg(all(feature = "v8", not(feature = "quickjs")))]
    { return Some(glyx_runtime::V8Runtime::compile_to_code_cache(source, snapshot)); }
    #[cfg(not(any(feature = "quickjs", feature = "v8")))]
    { let _ = (source, snapshot); None }
}

/// Use the ICU data the runner found in its own executable, `len` bytes at `offset` (QuickJS has no ICU): see `glyx_runtime::icu`. Call
/// before [`run`].
pub fn use_icu_data_in(exe: std::path::PathBuf, offset: u64, len: usize) {
    #[cfg(feature = "v8")]
    glyx_runtime::icu::use_data_in(exe, offset, len);
    #[cfg(not(feature = "v8"))]
    let _ = (exe, offset, len);
}

/// Top-level configuration passed to [`run`].
pub struct AppConfig {
    /// Window / display settings.
    pub window: WindowConfig,
    /// JavaScript source evaluated at startup.
    ///
    /// Use `include_str!` in your example or application crate to embed a
    /// `.js` file at compile time:
    ///
    /// ```ignore
    /// // Illustrative — the include_str! path is relative to your crate.
    /// glyx_core::run(glyx_core::AppConfig {
    ///     window: glyx_core::WindowConfig::default(),
    ///     js_src: Some(include_str!("../js/app.js").to_string()),
    ///     snapshot_blob: None,
    ///     dev_mode: None,
    ///     extensions: vec![],
    ///     js_plugins: vec![],
    /// });
    /// ```
    pub js_src: Option<String>,
    /// `js_src` already compiled (QuickJS bytecode, or a V8 code cache) by the runner this app ships in, from the build's trailer.
    /// Used instead of parsing the source; if the runtime rejects it the source is evaluated as before.
    pub js_precompiled: Option<Vec<u8>>,
    /// Pre-executed V8 snapshot blob (from glyx-snapshot tool).
    ///
    /// When provided, the isolate is restored from the snapshot (fast startup ~50ms).
    /// Falls back to eval() if not provided or if in dev mode.
    pub snapshot_blob: Option<Vec<u8>>,
    pub dev_mode: Option<DevModeConfig>,
    /// Optional native Rust extensions that register custom __glyx_* bindings.
    pub extensions: Vec<Box<dyn GlyxExtension>>,
    /// Bundled JS plugins from `glyx.config.json` `plugins` array.
    /// Each plugin's exported async functions are callable via `backend.<name>.<fn>()`.
    pub js_plugins: Vec<JsPlugin>,
    /// ICU locale set for `Intl.*` / `.toLocaleString()`. The first entry becomes
    /// the default ICU locale. Read from the `locales` field of `glyx.config`,
    /// defaulting to `["en"]`.
    pub locales: Vec<String>,
}

impl AppConfig {
    /// Load configuration from `glyx.config.json` in the current directory.
    ///
    /// JS source is read from the path specified in `glyx.config.json`'s `dev.output`
    /// field (defaults to `dist/app.js`). This is the zero-boilerplate entry point:
    /// ```no_run
    /// fn main() {
    ///     glyx_core::run(glyx_core::AppConfig::from_config());
    /// }
    /// ```
    pub fn from_config() -> Self {
        let mut window = WindowConfig::default();
        let (caps, js_plugins) = load_glyx_config(&mut window);
        glyx_security::init(caps);
        let snapshot_blob = embedded_snapshot_blob();
        // Prefer build-time embedded app JS (snapshot mode), fall back to reading from disk.
        // The snapshot contains only stubs+polyfills; the app code is always eval'd at runtime.
        let js_src = embedded_app_js().or_else(read_output_js);
        let locales = window.locales.clone();
        AppConfig {
            window,
            js_src,
            js_precompiled: None,
            snapshot_blob,
            dev_mode:      build_dev_mode_config(),
            extensions:    vec![],
            js_plugins,
            locales,
        }
    }

    /// Create an AppConfig from a binary trailer payload appended to the runner executable.
    ///
    /// Called by glyx-runner when it detects embedded payload in its own bytes.
    /// The trailer is written by `glyx build --mode snapshot` for JS-only projects
    /// without invoking cargo.
    pub fn from_trailer(snapshot_blob: Vec<u8>, js_src: String, js_precompiled: Option<Vec<u8>>, config_json: &str) -> Self {
        let mut window = WindowConfig::default();
        let (caps, js_plugins) = apply_config_json(config_json, &mut window);
        glyx_security::init(caps);
        let locales = window.locales.clone();
        AppConfig {
            window,
            js_src: Some(js_src),
            js_precompiled,
            snapshot_blob: Some(snapshot_blob),
            dev_mode: None,
            extensions: vec![],
            js_plugins,
            locales,
        }
    }
}

#[derive(Clone)]
pub struct DevModeConfig {
    pub project_root: PathBuf,
    pub entry_jsx: PathBuf,
    pub output_js: PathBuf,
    pub watch_paths: Vec<PathBuf>,
}

impl DevModeConfig {
    pub fn new(project_root: PathBuf, entry_jsx: PathBuf, output_js: PathBuf, watch_paths: Vec<PathBuf>) -> Self {
        Self { project_root, entry_jsx, output_js, watch_paths }
    }

    pub fn from_entry(project_root: PathBuf, entry_jsx: PathBuf, output_js: PathBuf) -> Self {
        let mut watch_paths = Vec::new();
        if let Some(parent) = entry_jsx.parent() {
            watch_paths.push(parent.to_path_buf());
        }
        Self { project_root, entry_jsx, output_js, watch_paths }
    }
}

// ── Cached label ──────────────────────────────────────────────────────────────
// The cache that holds these, and sizes itself, is in `label_cache.rs`.

/// A shaped text label — holds the Parley layout plus pre-computed metrics
/// for centering inside a box without re-querying the layout object.
struct CachedLabel {
    layout: TextLayout,
    /// Pre-computed advance width for horizontal centering.
    width:       f64,
    /// Width including trailing whitespace (single-line spans measure by it).
    full_width:  f64,
    /// Parley's full line-box height including all wrapped lines.
    /// Used to detect whether the layout box was auto-sized to the text —
    /// in which case we top-align rather than center-align vertically.
    text_height: f64,
    /// Offset from the layout-box top (`ty`) to where the cursor rect starts.
    /// Skips the leading above the ascenders so the cursor isn't drawn above
    /// the visible glyphs.
    cursor_top:    f64,
    /// Height of the cursor rect — spans from ascenders to descenders only,
    /// excluding any line leading.
    cursor_height: f64,
}

impl CachedLabel {
    fn new(ts: &mut TextSystem, text: &str, font_size: f32, max_width: f32, color: [u8; 4], bold: bool, italic: bool, line_height: Option<f32>) -> Self {
        Self::new_in(ts, text, font_size, max_width, color, bold, italic, line_height, 0)
    }

    /// `new` in a font family from `glyx_text::family_id`.
    #[allow(clippy::too_many_arguments)]
    fn new_in(ts: &mut TextSystem, text: &str, font_size: f32, max_width: f32, color: [u8; 4], bold: bool, italic: bool, line_height: Option<f32>, family: u16) -> Self {
        let layout      = ts.styled_label_in(text, font_size, max_width, bold, italic, line_height, family);
        let width       = layout.width() as f64;
        let full_width  = layout.full_width() as f64;
        let text_height = layout.height() as f64;
        // For an empty string Parley produces no glyph runs, so ascent() = 0.
        // Shape a reference "M" at the same size to get the real font ascent.
        let ref_layout = if layout.ascent() > 0.1 {
            None
        } else {
            Some(ts.label_centered("M", font_size, max_width))
        };
        let _ = color; // used at draw time via frame.draw_text
        let src = ref_layout.as_ref().unwrap_or(&layout);
        let (cursor_top_raw, cursor_height_raw) = src.cursor_metrics();
        Self {
            layout,
            width,
            full_width,
            text_height,
            cursor_top:    cursor_top_raw    as f64,
            cursor_height: cursor_height_raw as f64,
        }
    }
}

// ── Colour helpers ─────────────────────────────────────────────────────────────

fn rgba_to_vello(c: [u8; 4]) -> peniko::Color {
    peniko::Color::from_rgba8(c[0], c[1], c[2], c[3])
}

/// One-shot CPU compositing of a splash frame (background fill + centered/
/// scaled image) into a raw RGBA8 buffer, for the pre-init splash window's
/// single `SoftPresent::present_rgba` call — before any GPU renderer or
/// Vello frame exists. Scaling math mirrors the normal (post-handoff)
/// splash overlay drawn in the main render loop, just writing bytes
/// directly instead of issuing `AnyFrame` draw calls. Nearest-neighbor
/// sampling: adequate for a single, typically-small splash asset, and
/// keeps this self-contained rather than pulling in a general image-
/// resizing dependency for one call site.
fn composite_splash_frame(
    bg: [u8; 4], img: Option<&peniko::ImageData>, image_scale: f64, w: u32, h: u32,
) -> Vec<u8> {
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
    for px in buf.chunks_exact_mut(4) { px.copy_from_slice(&bg); }

    let Some(img) = img else { return buf };
    let (sw, sh) = (w as f64, h as f64);
    let (iw, ih) = (img.width as f64, img.height as f64);
    if iw <= 0.0 || ih <= 0.0 || w == 0 || h == 0 { return buf; }

    let fit_scale = (sw / iw).min(sh / ih).min(1.0);
    let max_dim   = sw.min(sh) * image_scale;
    let cap_scale = (max_dim / iw).min(max_dim / ih);
    let scale = fit_scale.min(cap_scale);
    let dw = ((iw * scale).round() as i64).max(1);
    let dh = ((ih * scale).round() as i64).max(1);
    let dx = ((sw - dw as f64) * 0.5).round() as i64;
    let dy = ((sh - dh as f64) * 0.5).round() as i64;

    let src   = img.data.as_ref();
    let src_w = img.width  as i64;
    let src_h = img.height as i64;

    for out_y in 0..dh {
        let py = dy + out_y;
        if py < 0 || py >= h as i64 { continue; }
        let sy = ((out_y as f64 / dh as f64) * src_h as f64) as i64;
        let sy = sy.clamp(0, src_h - 1);
        for out_x in 0..dw {
            let pxi = dx + out_x;
            if pxi < 0 || pxi >= w as i64 { continue; }
            let sx = ((out_x as f64 / dw as f64) * src_w as f64) as i64;
            let sx = sx.clamp(0, src_w - 1);
            let src_i = ((sy * src_w + sx) * 4) as usize;
            if src_i + 4 > src.len() { continue; }
            let dst_i = ((py * w as i64 + pxi) * 4) as usize;
            let sa = src[src_i + 3] as u32;
            if sa >= 255 {
                buf[dst_i..dst_i + 4].copy_from_slice(&src[src_i..src_i + 4]);
            } else if sa > 0 {
                let inv = 255 - sa;
                for c in 0..3 {
                    let s = src[src_i + c] as u32;
                    let d = buf[dst_i + c] as u32;
                    buf[dst_i + c] = ((s * sa + d * inv) / 255) as u8;
                }
                buf[dst_i + 3] = 255;
            }
        }
    }
    buf
}

/// Failed surface acquisitions in a row (outdated, lost or invalid) before a window gives up on the GPU; see `surface_failures`.
const SURFACE_FAILURE_LIMIT: u8 = 5;

/// Move a window whose GPU stopped working (`GpuContext::is_hung`), or whose surface keeps failing, to the CPU renderer, so the app
/// goes on instead of freezing. `reason` completes the log line.
/// `false` when that is not possible either; it is tried once.
///
/// The GPU objects are leaked, not dropped: dropping wgpu's queue waits for the stuck work and then aborts the process.
fn fall_back_to_cpu(s: &mut PerWindowState, background: [u8; 4], reason: &str) -> bool {
    if s.gpu_upgrade_failed { return false; }
    // Also keeps a Canvas3D node from bringing the GPU back.
    s.gpu_upgrade_failed = true;
    let present = match soft_present::SoftPresent::new(Arc::clone(&s.window)) {
        Ok(p) => p,
        Err(e) => {
            log::error!("This window cannot draw with the GPU ({reason}) and the CPU renderer is not available: {e}");
            return false;
        }
    };
    log::error!("This window now uses the CPU renderer: {reason}. To start with it: renderMode: 'skia', or GLYX_CPU_RENDER=1.");
    let size = s.window.inner_size();
    let mut renderer = AnyRenderer::TinySkia(glyx_renderer::TinySkiaRenderer::new_cpu_only(size.width.max(1), size.height.max(1)));
    renderer.set_background_color(rgba_to_vello(background));
    std::mem::forget(std::mem::replace(&mut s.renderer, renderer));
    std::mem::forget(std::mem::replace(&mut s.gpu, Present::Soft(present)));
    #[cfg(feature = "canvas3d")]
    {
        std::mem::forget(s.renderer_3d.take());
        s.gpu_was_upgraded = false;
    }
    s.scene_cache.clear();
    s.scene_cache_new.clear();
    s.boundary_scene_cache.clear();
    s.boundary_scene_cache_new.clear();
    s.canvas_pixels.clear();
    s.pipeline_cache_saved = false;
    true
}

/// Returns `true` if any descendant of `id` with `pressable=true` covers (cx, cy).
/// Used by the drag check to yield window-drag priority to interactive children
/// inside a `glyxDraggable` region (e.g. buttons inside a custom title bar).
/// Fill `slot` with the just-rendered `texture`'s pixels, once, if a
/// screenshot was requested (`slot.result` still empty). Call right before
/// `texture.present()` on every wgpu present path — see `PerWindowState::gpu_screenshot`.
#[cfg(feature = "dev")]
fn capture_gpu_screenshot(
    slot: &mut Option<GpuScreenshotSlot>,
    gpu: &GpuContext,
    texture: &glyx_gpu::wgpu::SurfaceTexture,
) {
    let Some(slot) = slot.as_mut() else { return };
    if slot.result.is_some() { return; }
    let (w, h) = (texture.texture.width(), texture.texture.height());
    slot.result = Some((w, h, gpu.read_texture_rgba_async(&texture.texture, w, h)));
}

fn has_pressable_descendant_at(
    id:     u32,
    cx:     f32,
    cy:     f32,
    nodes:  &glyx_runtime::IdMap<u32, JsNode>,
    cache:  &glyx_runtime::IdMap<u32, [f32; 4]>,
) -> bool {
    let Some(node) = nodes.get(&id) else { return false };
    for &child_id in &node.children {
        if let Some(child) = nodes.get(&child_id) {
            // Direct pressable covering cursor → stop drag
            if child.props.pressable == Some(true) {
                if cache.get(&child_id).map_or(false, |&[x, y, w, h]| {
                    cx >= x && cx <= x + w && cy >= y && cy <= y + h
                }) {
                    return true;
                }
            }
            // Recurse into non-pressable containers (e.g. a row View wrapping buttons)
            if has_pressable_descendant_at(child_id, cx, cy, nodes, cache) {
                return true;
            }
        }
    }
    false
}

/// After focus moves to `id` (Tab/Shift+Tab, AT-driven focus, or focus
/// survival on node removal), scroll it into view if it's outside its
/// nearest scrollable ancestor's viewport, on each axis. Shared by all three call sites
/// so the behavior — and any future fix to it — stays in exactly one place.
fn reveal_focus_if_needed(s: &PerWindowState, id: u32) {
    if let Some((scroll_id, new_scroll_y)) = scroll_reveal_target(s, id) {
        s.runtime.push_event(InputEvent::ScrollIntoView { node_id: scroll_id, scroll_y: new_scroll_y });
    }
    // The nearest ancestor that scrolls sideways is not always the one that scrolls up and down (a list
    // inside a horizontal pane), so the two axes are revealed separately.
    if let Some((scroll_id, new_scroll_x)) = layout::scroll_reveal_target_x(s, id) {
        s.runtime.push_event(InputEvent::ScrollIntoViewX { node_id: scroll_id, scroll_x: new_scroll_x });
    }
}

/// Try to start a scrollbar interaction at the current cursor position, on the vertical bar along a
/// scroller's right edge or the horizontal one along the bottom of a node that scrolls sideways.
/// Thumb hit → drag from the current scroll position.  Track hit → JUMP the
/// scroll so the thumb centers on the click, then drag from there (standard
/// scrollbar behavior).  Pushes the jump event itself; returns the drag state.
fn try_start_scrollbar_drag(s: &mut PerWindowState) -> Option<ScrollbarDragState> {
    let cx = s.cursor_x as f64;
    let cy = s.cursor_y as f64;
    let mut result: Option<(ScrollbarDragState, Option<f64>, f64)> = None;
    {
        let layout_cache = s.runtime.layout_cache();
        let cache = layout_cache.lock();
        for (&id, node) in &s.js_nodes {
            // Only clip containers (ScrollViews) own scrollbars.
            let overflows = matches!(node.props.overflow.as_deref(), Some("hidden" | "scroll"));
            if !(node.props.clip.unwrap_or(false) || overflows) { continue; }
            if !node.props.show_scrollbar.unwrap_or(true) { continue; }
            // Hit-test with SCREEN-SPACE coords (scroll-adjusted cache), which is
            // where the scrollbar is actually painted — raw Taffy coords are wrong
            // for panes inside scrolled/offset ancestors.
            let Some(&[nx, ny, nw, nh]) = cache.get(&id) else { continue };
            let (rx, ry, rw, rh) = (nx as f64, ny as f64, nw as f64, nh as f64);
            let bar_w = node.props.scrollbar_width.unwrap_or(8.0) as f64;
            let track_x = rx + rw - bar_w;
            if cx < track_x || cx > rx + rw { continue; }
            if cy < ry || cy > ry + rh { continue; }
            let scroll_y = node.props.scroll_offset_y.unwrap_or(0.0) as f64;
            // Content height from raw Taffy child rects (scroll-independent).
            let Some(lid) = node.layout_id else { continue };
            let Some(rl) = s.resolved_rect(lid) else { continue };
            let max_child_bottom: f64 = node.children.iter()
                .filter_map(|&cid| {
                    let cn   = s.js_nodes.get(&cid)?;
                    let clid = cn.layout_id?;
                    s.resolved_rect(clid).map(|crl| (crl.y + crl.height) as f64)
                })
                .fold(f64::NEG_INFINITY, f64::max);
            if !max_child_bottom.is_finite() { continue; }
            let content_h = max_child_bottom - rl.y as f64;
            let Some((_tx, ty, _tw, th)) = compute_scrollbar_thumb(
                rx, ry, rw, rh, scroll_y, content_h, bar_w,
            ) else { continue };
            let scroll_range = (content_h - rh).max(0.0);
            let on_thumb = cy >= ty && cy <= ty + th;
            // Track click: jump so the thumb centers on the cursor.
            let jump = if on_thumb { None } else {
                let drag_range = (rh - th).max(1.0);
                Some(((cy - ry - th / 2.0) / drag_range).clamp(0.0, 1.0) * scroll_range)
            };
            // Multiple clip nodes can cover this point (nested scrollables,
            // side-by-side panes under a common clipping ancestor).  Keep the
            // INNERMOST one — smallest area wins; js_nodes iteration order is
            // arbitrary HashMap order and must not decide.
            let area = rw * rh;
            let smaller = result.as_ref().map_or(true, |(_, _, prev_area)| area < *prev_area);
            if smaller {
                result = Some((ScrollbarDragState {
                    node_id: id,
                    horizontal: false,
                    track_len: rh,
                    thumb_len: th,
                    scroll_range,
                    start_scroll: jump.unwrap_or(scroll_y),
                    start_mouse: cy,
                }, jump, area));
            }
        }
        // The horizontal bars, along the bottom edge of nodes that scroll sideways.
        for (&id, node) in &s.js_nodes {
            let Some(scroll_x) = node.props.scroll_offset_x.map(|x| x as f64) else { continue };
            let overflows = matches!(node.props.overflow.as_deref(), Some("hidden" | "scroll"));
            if !(node.props.clip.unwrap_or(false) || overflows) { continue; }
            if !node.props.show_scrollbar.unwrap_or(true) { continue; }
            let Some(&[nx, ny, nw, nh]) = cache.get(&id) else { continue };
            let (rx, ry, rw, rh) = (nx as f64, ny as f64, nw as f64, nh as f64);
            let bar_w = node.props.scrollbar_width.unwrap_or(8.0) as f64;
            if cy < ry + rh - bar_w || cy > ry + rh { continue; }
            if cx < rx || cx > rx + rw { continue; }
            let Some(lid) = node.layout_id else { continue };
            let Some(rl) = s.resolved_rect(lid) else { continue };
            let max_child_right: f64 = node.children.iter()
                .filter_map(|&cid| {
                    let cn   = s.js_nodes.get(&cid)?;
                    let clid = cn.layout_id?;
                    s.resolved_rect(clid).map(|crl| (crl.x + crl.width) as f64)
                })
                .fold(f64::NEG_INFINITY, f64::max);
            if !max_child_right.is_finite() { continue; }
            let content_w = max_child_right - rl.x as f64;
            let Some((tx, _ty, tw, _th)) = render::compute_hscrollbar_thumb(
                rx, ry, rw, rh, scroll_x, content_w, bar_w,
            ) else { continue };
            let scroll_range = (content_w - rw).max(0.0);
            let on_thumb = cx >= tx && cx <= tx + tw;
            let jump = if on_thumb { None } else {
                let drag_range = (rw - tw).max(1.0);
                Some(((cx - rx - tw / 2.0) / drag_range).clamp(0.0, 1.0) * scroll_range)
            };
            let area = rw * rh;
            let smaller = result.as_ref().map_or(true, |(_, _, prev_area)| area < *prev_area);
            if smaller {
                result = Some((ScrollbarDragState {
                    node_id: id,
                    horizontal: true,
                    track_len: rw,
                    thumb_len: tw,
                    scroll_range,
                    start_scroll: jump.unwrap_or(scroll_x),
                    start_mouse: cx,
                }, jump, area));
            }
        }
    }
    let (drag, jump, _) = result?;
    if let Some(target) = jump {
        if drag.horizontal {
            s.runtime.push_event(InputEvent::ScrollbarDragX { node_id: drag.node_id, scroll_x: target as f32 });
        } else {
            s.runtime.push_event(InputEvent::ScrollbarDrag { node_id: drag.node_id, scroll_y: target as f32 });
        }
        (s.request_redraw)();
    }
    Some(drag)
}

// ── Window controller builder ─────────────────────────────────────────────────

/// Register `scheme://` as a URL handler in the Windows registry under HKCU.
/// Uses the built-in `reg.exe` tool — no extra dependencies, no admin rights.
/// Called once at startup; idempotent (safe to call on every launch).
#[cfg(target_os = "windows")]
fn register_deeplink_scheme_windows(scheme: &str) {
    let exe = match std::env::current_exe() {
        Ok(p) => p.to_string_lossy().into_owned(),
        Err(_) => return,
    };
    // Normalise forward slashes to backslashes (Windows registry convention).
    let exe = exe.replace('/', "\\");

    // The command value: "C:\path\to\app.exe" "%1"
    let cmd_value = format!("\"{}\" \"%1\"", exe);

    let entries = [
        (
            format!("HKCU\\Software\\Classes\\{scheme}"),
            None,  // default value
            format!("URL:{scheme} Protocol"),
        ),
        (
            format!("HKCU\\Software\\Classes\\{scheme}"),
            Some("URL Protocol"),
            String::new(),
        ),
        (
            format!("HKCU\\Software\\Classes\\{scheme}\\shell\\open\\command"),
            None,
            cmd_value,
        ),
    ];

    for (key, value_name, data) in &entries {
        let mut args = vec!["add", key, "/f", "/d", data];
        if let Some(vn) = value_name {
            args.extend_from_slice(&["/v", vn]);
        } else {
            args.push("/ve");  // default (unnamed) value
        }
        let _ = std::process::Command::new("reg").args(&args).output();
    }

    log::debug!("glyx: registered deep-link scheme {}:// → {}", scheme, exe);
}

fn build_window_controller(
    window: Arc<winit::window::Window>,
    create_window_fn: Option<Arc<dyn Fn(u32, String, u32, u32) + Send + Sync>>,
    quit_fn:    Option<Arc<dyn Fn() + Send + Sync>>,
    restart_fn: Option<Arc<dyn Fn() + Send + Sync>>,
    unit_mode:  units::UnitMode,
) -> WindowController {
    use winit::window::Fullscreen;

    // Extract the raw platform handle (Windows HWND, macOS NSView) so dialogs can be parented to
    // the Glyx window and appear in front of it rather than behind it.
    let hwnd: Option<isize> = {
        #[cfg(target_os = "windows")]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            window.window_handle().ok().and_then(|h| {
                match h.as_raw() {
                    RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                    _ => None,
                }
            })
        }
        #[cfg(target_os = "macos")]
        {
            // The window's NSView: what a native popup menu is shown on (dialogs ignore this handle off Windows).
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            window.window_handle().ok().and_then(|h| {
                match h.as_raw() {
                    RawWindowHandle::AppKit(w) => Some(w.ns_view.as_ptr() as isize),
                    _ => None,
                }
            })
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        { None }
    };

    let w1 = Arc::clone(&window);
    let w2 = Arc::clone(&window);
    let w3 = Arc::clone(&window);
    let w4 = Arc::clone(&window);
    let w5 = Arc::clone(&window);
    let w6 = Arc::clone(&window);
    let w7 = Arc::clone(&window);
    let w8 = Arc::clone(&window);
    let w9 = Arc::clone(&window);
    let w10 = Arc::clone(&window);
    let w11 = Arc::clone(&window);
    let w_scale = Arc::clone(&window);
    let w_size  = Arc::clone(&window);
    let w_screen = Arc::clone(&window);

    WindowController {
        // Layout units: physical pixels, or logical ones with `window.units: 'logical'`.
        get_window_size: Arc::new(move || {
            let s = w1.inner_size();
            let scale = unit_mode.scale(&w_size);
            ((s.width as f32 / scale).round() as u32, (s.height as f32 / scale).round() as u32)
        }),
        // The display's scale (or `GLYX_SCALE_FACTOR`, which only applies with logical units).
        get_scale_factor: Arc::new(move || unit_mode.override_scale.unwrap_or_else(|| w_scale.scale_factor())),
        get_screen_size: Arc::new(move || {
            let monitor = w2.current_monitor()?;
            let s = monitor.size();
            let scale = unit_mode.scale(&w_screen);
            Some(((s.width as f32 / scale).round() as u32, (s.height as f32 / scale).round() as u32))
        }),
        request_redraw: Arc::new(move || {
            w10.request_redraw();
        }),
        set_fullscreen: Arc::new(move |full| {
            if full {
                w3.set_fullscreen(Some(Fullscreen::Borderless(None)));
            } else {
                w3.set_fullscreen(None);
            }
        }),
        set_maximized: Arc::new(move |maximized| {
            w4.set_maximized(maximized);
        }),
        set_minimized: Arc::new(move |minimized| {
            w5.set_minimized(minimized);
        }),
        is_fullscreen: Arc::new(move || {
            w6.fullscreen().is_some()
        }),
        is_maximized: Arc::new(move || {
            w7.is_maximized()
        }),
        set_always_on_top: Arc::new(move |on| {
            use winit::window::WindowLevel;
            w8.set_window_level(if on { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal });
        }),
        set_title: Arc::new(move |title| {
            w9.set_title(&title);
        }),
        set_cursor: Arc::new(move |name| {
            use winit::window::CursorIcon;
            let icon = match name.as_str() {
                "pointer"    => CursorIcon::Pointer,
                "text"       => CursorIcon::Text,
                "move"       => CursorIcon::Move,
                "grab"       => CursorIcon::Grab,
                "grabbing"   => CursorIcon::Grabbing,
                "col-resize" => CursorIcon::ColResize,
                "row-resize" => CursorIcon::RowResize,
                "ew-resize"  => CursorIcon::EwResize,
                "ns-resize"  => CursorIcon::NsResize,
                "crosshair"  => CursorIcon::Crosshair,
                "not-allowed"=> CursorIcon::NotAllowed,
                "wait"       => CursorIcon::Wait,
                _            => CursorIcon::Default,
            };
            w11.set_cursor(icon);
        }),
        hwnd,
        create_window: create_window_fn,
        quit:    quit_fn,
        restart: restart_fn,
    }
}

// ── Entry point ───────────────────────────────────────────────────────────────

pub fn run(mut config: AppConfig) -> bool {
    startup_mark("core: run() entered");
    // On Windows, Ctrl+C causes STATUS_CONTROL_C_EXIT (0xc000013a) by default,
    // which cargo treats as a failure even though the user intentionally quit.
    // Install a console ctrl handler that exits cleanly with code 0.
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn SetConsoleCtrlHandler(
                handler: Option<unsafe extern "system" fn(u32) -> i32>,
                add: i32,
            ) -> i32;
        }
        unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> i32 {
            std::process::exit(0);
        }
        unsafe { SetConsoleCtrlHandler(Some(ctrl_handler), 1); }
    }

    // Install Rust panic hook early so panics during init are also captured.
    install_panic_hook();

    // Set module-specific log levels first so they take precedence over any
    // global level set by RUST_LOG (e.g. RUST_LOG=info would otherwise
    // re-enable the very noisy wgpu_core submission-index spam).
    let mut log_builder = env_logger::Builder::new();
    log_builder
        .filter_module("wgpu_core", log::LevelFilter::Warn)
        .filter_module("wgpu_hal",  log::LevelFilter::Warn)
        .filter_module("naga",      log::LevelFilter::Warn)
        .filter_level(log::LevelFilter::Info);
    // RUST_LOG can still add more specific directives (e.g. glyx_core=debug)
    // but cannot remove the per-module suppression above.
    if let Ok(rust_log) = std::env::var("RUST_LOG") {
        log_builder.parse_filters(&rust_log);
    }
    // try_init silently skips if a logger is already registered (e.g. glyx-runner
    // calls env_logger::init() before invoking glyx_core::run()).
    let _ = log_builder.try_init();

    // Load .env from the working directory (or any parent) if one exists.
    match dotenvy::dotenv() {
        Ok(path) => log::info!("glyx: loaded env from {}", path.display()),
        Err(dotenvy::Error::Io(_)) => {}
        Err(e) => log::warn!("glyx: .env parse error: {e}"),
    }

    // Init security from config only if not already done (e.g. via AppConfig::from_config()).
    // This fallback ensures security is initialised even when AppConfig is built manually.
    if !glyx_security::is_initialized() {
        let (caps, _plugins) = load_glyx_config(&mut config.window);
        glyx_security::init(caps);
    }

    // ── Autostart: tell the app it was started at login, not by hand ──
    if glyx_runtime::autostart::was_opened_at_login() {
        #[allow(unused_unsafe)]
        unsafe { std::env::set_var("GLYX_OPENED_AT_LOGIN", "1"); }
        log::info!("glyx: started at login ({} on the command line)", glyx_runtime::autostart::AUTOSTART_ARG);
    }

    // ── Deep link: check launch args for a URL matching the configured scheme ──
    //
    // M4: Single-instance deep-link IPC via named pipe (Windows) or Unix socket
    // (Linux/macOS) instead of TCP.  Named IPC has no discoverable port and no
    // race window between reading the port file and connecting.
    //
    //   Windows: \\.\pipe\glyx-{app_name}
    //   Unix:    /tmp/.glyx-{app_name}.sock  (or $XDG_RUNTIME_DIR/... if set)
    //
    // The variable carries the IPC name so the async listener can be created
    // inside the WindowReady block on the tokio runtime.
    let mut single_instance_ipc: Option<String> = {
        if let Some(ref dl) = glyx_security::get().deeplink {
            let scheme_prefix = format!("{}://", dl.scheme);
            let launch_url: Option<String> = std::env::args()
                .skip(1)
                .find(|a| a.starts_with(&scheme_prefix));

            if let Some(ref url) = launch_url {
                #[allow(unused_unsafe)]
                unsafe { std::env::set_var("GLYX_LAUNCH_URL", url); }
                log::info!("glyx: deep-link launch URL: {}", url);
            }

            #[cfg(target_os = "windows")]
            register_deeplink_scheme_windows(&dl.scheme);

            if dl.single_instance {
                let app_name = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| "glyx-app".to_string());

                #[cfg(target_os = "windows")]
                let ipc_name = windows_pipe_name(&app_name);

                #[cfg(not(target_os = "windows"))]
                let ipc_name = {
                    let dir = std::env::var("XDG_RUNTIME_DIR")
                        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
                    format!("{}/.glyx-{}.sock", dir, app_name)
                };

                // Try to connect as a second instance.
                #[cfg(target_os = "windows")]
                let is_second = {
                    use std::io::Write;
                    // On Windows, named pipes can be opened with std::fs::File --
                    // OpenOptions wraps CreateFile internally.
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(&ipc_name)
                        .ok()
                        .and_then(|mut f| {
                            let payload = launch_url.as_deref().unwrap_or("").to_string() + "
";
                            f.write_all(payload.as_bytes()).ok()
                        })
                        .is_some()
                };

                #[cfg(not(target_os = "windows"))]
                let is_second = {
                    use std::io::Write;
                    std::os::unix::net::UnixStream::connect(&ipc_name)
                        .ok()
                        .and_then(|mut s| {
                            let payload = launch_url.as_deref().unwrap_or("").to_string() + "
";
                            s.write_all(payload.as_bytes()).ok()
                        })
                        .is_some()
                };

                if is_second {
                    log::info!("glyx: second instance -- forwarded URL and exiting");
                    std::process::exit(0);
                }

                // Clean up stale socket file on Unix before binding.
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = std::fs::remove_file(&ipc_name);
                    // chmod 0600 is set after bind in the listener task below.
                }

                log::info!("glyx: single-instance IPC at {}", ipc_name);
                Some(ipc_name)
            } else {
                None
            }
        } else {
            None
        }
    };

    // GLYX_PERF_CHECK=<duration_secs>:<budget_ms> — set by `glyx build --check-performance`.
    // After the given duration the app prints a JSON perf summary and exits.
    let perf_check: Option<(u64, f64)> = std::env::var("GLYX_PERF_CHECK").ok().and_then(|v| {
        let mut parts = v.splitn(2, ':');
        let dur  = parts.next()?.parse::<u64>().ok()?;
        let bud  = parts.next()?.parse::<f64>().ok()?;
        Some((dur, bud))
    });

    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_io()
        .enable_time()
        .build()
        .expect("Failed to build Tokio runtime");
    let tokio_handle = tokio_rt.handle().clone();

    #[cfg(feature = "v8")]
    init_v8();

    // Apply the app's default ICU locale (first declared `locales` entry) so
    // `Intl.*` / `.toLocaleString()` format correctly when no locale is passed.
    // V8-only — QuickJS's own Intl support (if any) isn't wired up yet.
    #[cfg(feature = "v8")]
    if let Some(locale) = config.locales.first().filter(|l| !l.is_empty()) {
        glyx_runtime::icu::set_default_locale(locale);
    }

    let AppConfig { mut window, js_src, js_precompiled, snapshot_blob, dev_mode: _dev_mode, extensions, js_plugins, locales: _locales } = config;
    let js_precompiled_arc = Arc::new(js_precompiled);
    // Capture before `window` is moved into glyx_shell::run().
    let window_decorations = window.decorations;

    // Load splash state from config (None = no splash configured).
    // Wrapped in Option so it can be moved into the main window's PerWindowState exactly once.
    let mut main_splash_state: Option<SplashState> = load_splash_state();

    // Shared across all windows.
    let ipc_bus        = new_ipc_bus();
    let next_window_id = Arc::new(std::sync::atomic::AtomicU32::new(1));

    // Wrap in Arc so secondary-window creation can reuse them.
    let js_src_arc        = Arc::new(js_src);
    // Only read in the #[cfg(feature = "v8")] snapshot-restore branch below —
    // QuickJS has no snapshot equivalent, so this is unused (by design) in a
    // quickjs-only build.
    #[cfg_attr(not(feature = "v8"), allow(unused_variables))]
    let snapshot_blob_arc = Arc::new(snapshot_blob);
    let extensions_arc    = Arc::new(extensions);
    let js_plugins_arc: glyx_runtime::JsPlugins = Arc::new(js_plugins);
    // Build the backend command registry once; share it across all windows.
    let backend_registry  = Arc::new(glyx_runtime::build_backend_registry(&*extensions_arc));

    // Per-window state: handle → PerWindowState.
    let mut windows: std::collections::HashMap<u32, PerWindowState> =
        std::collections::HashMap::new();

    // Save background color and render mode before `window` (ShellConfig) is moved into run().
    let window_bg = window.background_color;
    // `window.units` and `GLYX_SCALE_FACTOR`: how layout units relate to physical pixels (see `units.rs`).
    let unit_mode = units::UnitMode { logical: window.logical_units, override_scale: window.scale_override };
    // The settings registry: the `window` config values that replace a setting go in (a bad one is logged and the next source decides),
    // and every reader below takes the value in force (environment, then config, then the default).
    let settings = glyx_settings::global();
    // `renderMode` is a word in the config and an enum by now (an unknown word already became `gpu`); it goes in as a word, and the
    // value in force (the GLYX_RENDER_MODE variable wins over the config) is what picks the backend. Auto is resolved after the GPU
    // adapter is known.
    let configured_mode = match window.render_mode {
        RenderMode::Auto => "auto",
        RenderMode::Cpu => "cpu",
        RenderMode::Gpu => "gpu",
        RenderMode::TinySkia => "skia",
        RenderMode::Direct2D => "direct2d",
    };
    if let Err(e) = settings.apply_config("renderMode", glyx_settings::Value::Str(configured_mode.into())) {
        log::warn!("[glyx] config renderMode: {e}");
    }
    let render_mode_config = parse_render_mode(&settings.string("render.mode"));
    for (key, value) in [
        ("labelCacheEntries", window.label_cache_entries),
        ("canvasCacheMb", window.canvas_cache_mb),
        ("maxFps", window.max_fps),
        ("maxJsHeapMb", window.max_js_heap_mb),
        ("canvas.bufferKB", window.canvas_buffer_kb),
    ] {
        if let Some(n) = value {
            if let Err(e) = settings.apply_config(key, glyx_settings::Value::Int(n as i64)) {
                log::warn!("[glyx] config {key}: {e}");
            }
        }
    }
    // Canvas2D transport config — applied to each runtime after construction.
    let canvas_protocol  = window.canvas_protocol.clone();
    let canvas_buffer_kb = settings.int("canvas.bufferKB") as usize;
    // Compute V8 heap cap: explicit config wins; otherwise auto-calculate from
    // bundle size. V8-only — QuickJS has no isolate-heap-limit equivalent
    // wired up yet (its `new_with_ipc` takes no heap-cap argument), a known gap.
    #[cfg(feature = "v8")]
    let heap_cap_mb: usize = match settings.int("js.heapMb") {
        mb if mb > 0 => mb as usize,
        _ => {
            let bundle_bytes = (*js_src_arc).as_ref().map(|s| s.len()).unwrap_or(0);
            let is_dev = cfg!(feature = "dev");
            let cap = calc_heap_mb(bundle_bytes, is_dev);
            log::info!("[v8] heap cap: {cap} MB (auto from {:.2} MB bundle, dev={is_dev})", bundle_bytes as f64 / (1024.0 * 1024.0));
            cap
        }
    };

    // The shaped-label cache: pinned when the setting says so, otherwise it sizes itself (see `label_cache.rs`).
    let label_cache_pinned = label_cache::pinned_entries(settings.int("render.labelCache"));
    // The pixel cache for canvases repainted unchanged (see `canvas_cache.rs`): a byte budget, 0 = off.
    let canvas_cache_budget = canvas_cache::CanvasPixelCache::budget_from_mb(settings.int("render.canvasCacheMb"));

    // Pre-init splash window sizing: mirror the main window's own configured
    // dimensions so the handoff feels seamless (same size, no visible
    // resize/jump) — see `ShellConfig::splash_window`'s doc comment.
    if main_splash_state.is_some() {
        window.splash_window = Some(glyx_shell::ShellSplashWindow {
            width:  window.width,
            height: window.height,
        });
    }

    // Holds the pre-init splash window + its softbuffer surface from the
    // moment `SplashWindowReady` fires until the real main window's first
    // frame has rendered — at which point it's shown and this is dropped,
    // closing the splash window (glyx-shell never keeps its own reference —
    // see `ShellEvent::SplashWindowReady`'s doc comment). `None` for the
    // entire run when no splash is configured, or once handed off.
    let mut pending_splash: Option<(Arc<winit::window::Window>, soft_present::SoftPresent)> = None;

    // GDP devtools server (`GLYX_DEVTOOLS_PORT`): started on the first
    // WindowReady, the first point where an event-loop proxy exists to wake
    // an idle app when a request arrives.
    #[cfg(feature = "dev")]
    let mut devtools: Option<devtools::Devtools> = None;
    #[cfg(feature = "dev")]
    let mut devtools_started = false;

    startup_mark("core: entering the shell (window and event loop)");
    let restart = glyx_shell::run(window, move |event| {
        {
            static FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !FIRST.swap(true, std::sync::atomic::Ordering::Relaxed) { startup_mark("core: first shell event"); }
        }
        match event {
            // ── Pre-init splash window — paint it immediately, before any
            // GPU/JS setup for the real main window even starts. ──────────
            ShellEvent::SplashWindowReady { window } => {
                match soft_present::SoftPresent::new(Arc::clone(&window)) {
                    Ok(mut sp) => {
                        let (w, h) = (sp.width(), sp.height());
                        if let Some(splash) = &mut main_splash_state {
                            let bg    = splash.background;
                            let scale = splash.image_scale;
                            let rgba  = composite_splash_frame(bg, splash.current_image(), scale, w, h);
                            sp.present_rgba(&rgba, w, h, None, None);
                        }
                        pending_splash = Some((window, sp));
                    }
                    Err(e) => log::error!("glyx-core: failed to create splash window's SoftPresent: {}", e),
                }
            }
            // ── Window ready — initialise per-window subsystems ──────────
            ShellEvent::WindowReady { window_handle, window, proxy: ev_proxy, #[cfg(feature = "a11y")] a11y_update } => {
                startup_mark("core: window ready");
                #[cfg(feature = "dev")]
                if !devtools_started {
                    devtools_started = true;
                    devtools = devtools::Devtools::start_from_env(&tokio_handle, ev_proxy.clone());
                }
                // Resolve RenderMode → BackendKind.
                // The `render.cpuRender` setting (GLYX_CPU_RENDER=1) forces the cheapest CPU path (TinySkia) for
                // CI, headless testing, or machines without a supported GPU.
                let force_cpu = glyx_settings::global().bool("render.cpuRender");
                // Probe the adapter tier WITHOUT creating a device/swapchain —
                // if the backend resolves to TinySkia, we present via softbuffer
                // and never initialise wgpu at all (saves ~20 MB private +
                // ~47 MB GPU-shared on iGPUs where GPU memory is system RAM).
                let (probe_tier, probe_name) = gpu_probe::probe();
                startup_mark("core: GPU adapter probe done");
                let backend_kind = resolve_backend(render_mode_config, probe_tier, force_cpu);
                // Intel Macs + Vello is the configuration that can freeze on some
                // discrete AMD GPUs. 'auto' now avoids it; an explicit 'gpu' pin is
                // still allowed, with the workaround in the log.
                #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
                if render_mode_config == RenderMode::Gpu {
                    log::warn!(
                        "[glyx] renderMode='gpu' on Intel macOS uses Vello's Metal path; \
                         if the window freezes, use renderMode: 'skia' (or GLYX_RENDER_MODE=skia)."
                    );
                }
                // renderMode:'gpu' forced on a tier the 'auto' heuristic would have
                // routed to TinySkia (integrated/virtual GPU, or no adapter) puts
                // Vello's persistent compute buffer pool on what is effectively
                // system RAM — a real cost, not a false alarm. One-time warning so
                // apps that explicitly opted into 'gpu' know what they're trading.
                if render_mode_config == RenderMode::Gpu
                    && matches!(probe_tier, glyx_gpu::GpuTier::Integrated | glyx_gpu::GpuTier::None)
                {
                    log::warn!(
                        "[glyx] renderMode='gpu' forced on an integrated/virtual GPU ({}) — \
                         Vello's GPU buffer pool counts as system RAM here; 'auto' or \
                         'skia' would use TinySkia instead and use significantly less memory",
                        probe_name,
                    );
                }
                if render_mode_config == RenderMode::Auto {
                    log::info!(
                        "[glyx] renderMode=auto → {} ({})",
                        match &backend_kind {
                            BackendKind::TinySkia                 => "skia",
                            BackendKind::Vello { use_cpu: false } => "vello",
                            BackendKind::Vello { use_cpu: true  } => "vello/cpu",
                            // Auto never resolves to Direct2D (see resolve_backend
                            // and auto_never_selects_direct2d test) — unreachable
                            // in practice, kept for match exhaustiveness.
                            BackendKind::Direct2D                 => "direct2d",
                        },
                        probe_name,
                    );
                }
                // `render.softPresent` off (GLYX_NO_SOFT_PRESENT=1) keeps TinySkia on the wgpu present
                // path (escape hatch while the software path is new).
                let no_soft = !glyx_settings::global().bool("render.softPresent");
                let (present, mut renderer) =
                    if matches!(backend_kind, BackendKind::TinySkia) && !no_soft {
                        match soft_present::SoftPresent::new(Arc::clone(&window)) {
                            Ok(sp) => {
                                let size = window.inner_size();
                                let r = AnyRenderer::TinySkia(
                                    glyx_renderer::TinySkiaRenderer::new_cpu_only(
                                        size.width, size.height));
                                (Present::Soft(sp), r)
                            }
                            Err(e) => {
                                log::warn!("soft present unavailable ({e}); falling back to wgpu");
                                let gpu_ctx = pollster::block_on(GpuContext::new(window.clone()))
                                    .expect("Failed to initialise GPU");
                                let r = AnyRenderer::new(&gpu_ctx, backend_kind)
                                    .expect("Failed to initialise renderer");
                                (Present::Gpu(gpu_ctx), r)
                            }
                        }
                    } else if cfg!(target_os = "windows") && matches!(backend_kind, BackendKind::Direct2D) {
                        // Direct2D bypasses AnyRenderer::new entirely (same
                        // shape as the TinySkia soft-present branch above) —
                        // its device context comes from D2DPresent, which
                        // needs the window's raw HWND, not a wgpu GpuContext.
                        #[cfg(target_os = "windows")]
                        {
                            match d2d_present::D2DPresent::new(Arc::clone(&window)) {
                                Ok(dp) => {
                                    let r = AnyRenderer::Direct2D(
                                        glyx_renderer::Direct2DRenderer::new(
                                            dp.device_context().clone()));
                                    (Present::Direct2D(dp), r)
                                }
                                Err(e) => {
                                    log::warn!("Direct2D present unavailable ({e}); falling back to wgpu/TinySkia");
                                    let gpu_ctx = pollster::block_on(GpuContext::new(window.clone()))
                                        .expect("Failed to initialise GPU");
                                    let r = AnyRenderer::new(&gpu_ctx, BackendKind::TinySkia)
                                        .expect("Failed to initialise renderer");
                                    (Present::Gpu(gpu_ctx), r)
                                }
                            }
                        }
                        #[cfg(not(target_os = "windows"))]
                        unreachable!("cfg!(target_os = \"windows\") guard above")
                    } else {
                        let gpu_ctx = pollster::block_on(GpuContext::new(window.clone()))
                            .expect("Failed to initialise GPU");
                        let r = AnyRenderer::new(&gpu_ctx, backend_kind)
                            .expect("Failed to initialise renderer");
                        (Present::Gpu(gpu_ctx), r)
                    };
                // Apply window background color so the GPU clear matches the
                // app theme from frame zero — no blank white flash on startup.
                renderer.set_background_color(rgba_to_vello(window_bg));

                // Build callbacks that send events to the shell event loop.
                let proxy_for_fn = ev_proxy.clone();
                let create_fn: Arc<dyn Fn(u32, String, u32, u32) + Send + Sync> =
                    Arc::new(move |id, title, width, height| {
                        let _ = proxy_for_fn.send_event(
                            GlyxUserEvent::CreateWindow { id, title, width, height }
                        );
                    });

                let proxy_quit = ev_proxy.clone();
                let quit_fn: Arc<dyn Fn() + Send + Sync> =
                    Arc::new(move || { let _ = proxy_quit.send_event(GlyxUserEvent::Quit); });

                let proxy_restart = ev_proxy.clone();
                let restart_fn: Arc<dyn Fn() + Send + Sync> =
                    Arc::new(move || { let _ = proxy_restart.send_event(GlyxUserEvent::Restart); });

                let window_ctrl = build_window_controller(
                    Arc::clone(&window),
                    Some(Arc::clone(&create_fn)),
                    Some(Arc::clone(&quit_fn)),
                    Some(Arc::clone(&restart_fn)),
                    unit_mode,
                );

                // Register in the window registry so duplicate-create calls
                // can find and focus this window.  The key for windows created
                // via glyxWindow.create was reserved by the binding; for the
                // main window the title is used (only matters when the
                // preventDuplicateWindows config is on).
                {
                    let wf = Arc::clone(&window);
                    glyx_runtime::window_registry_attach(
                        window_handle,
                        window.title(),
                        Arc::new(move || {
                            wf.set_minimized(false);
                            wf.focus_window();
                        }),
                    );
                }

                let ipc_clone  = Arc::clone(&ipc_bus);
                let nwid       = Arc::clone(&next_window_id);
                // Create the shared perf Arc BEFORE the runtime so both
                // PerWindowState (writer) and AsyncState binding (reader) share it.
                let shared_perf: Arc<Mutex<glyx_perf::PerfState>> =
                    Arc::new(Mutex::new(glyx_perf::PerfState::new()));

                // GLYX_PERF_CHECK: apply budget, then spawn a timer that exits after duration.
                if let Some((duration_secs, budget_ms)) = perf_check {
                    shared_perf.lock().budget_ms = budget_ms;
                    let perf_arc  = Arc::clone(&shared_perf);
                    let proxy_pc  = ev_proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(duration_secs));
                        // Print perf summary to stdout for CLI to capture.
                        let p = perf_arc.lock();
                        let violations = p.violations.len();
                        let avg_ms = p.avg_frame_time();
                        let p99_ms = p.p99_frame_time();
                        let fps    = p.fps();
                        drop(p);
                        let pass = violations == 0;
                        println!("GLYX_PERF_RESULT:{{\"violations\":{violations},\"avgFrameMs\":{avg_ms:.2},\"p99FrameMs\":{p99_ms:.2},\"fps\":{fps:.1},\"pass\":{pass}}}");
                        let _ = proxy_pc.send_event(GlyxUserEvent::Quit);
                    });
                }

                startup_mark("core: renderer and present ready");
                // Construct the selected JsRuntime backend. Compile-time choice
                // (see memory/backend-droppability-goals.md — picking one drops
                // the other's dependency entirely, not a runtime toggle).
                // `Box<dyn JsRuntime>` from here on — everything past this point
                // (canvas init, register_extensions, eval, deeplink wiring) goes
                // through trait methods only, uniformly across backends.
                #[cfg(feature = "v8")]
                let mut rt: Box<dyn glyx_runtime::JsRuntime> = if let Some(ref blob) = *snapshot_blob_arc {
                    match GlyxRuntime::new_from_snapshot_with_ipc(
                        blob, tokio_handle.clone(), Some(window_ctrl),
                        Arc::clone(&ipc_clone), window_handle, Arc::clone(&nwid),
                        Arc::clone(&shared_perf),
                        Arc::clone(&backend_registry),
                        Arc::clone(&js_plugins_arc),
                        heap_cap_mb,
                    ) {
                        Ok(rt) => {
                            log::info!("Window {}: restored from snapshot", window_handle);
                            Box::new(rt)
                        }
                        Err(e) => {
                            log::warn!("Window {}: snapshot restore failed ({}); eval mode", window_handle, e);
                            let proxy_fb  = ev_proxy.clone();
                            let proxy_qfb = ev_proxy.clone();
                            let proxy_rfb = ev_proxy.clone();
                            let wc = build_window_controller(
                                Arc::clone(&window),
                                Some(Arc::new(move |id, title, width, height| {
                                    let _ = proxy_fb.send_event(
                                        GlyxUserEvent::CreateWindow { id, title, width, height }
                                    );
                                })),
                                Some(Arc::new(move || {
                                    let _ = proxy_qfb.send_event(GlyxUserEvent::Quit);
                                })),
                                Some(Arc::new(move || {
                                    let _ = proxy_rfb.send_event(GlyxUserEvent::Restart);
                                })),
                                unit_mode,
                            );
                            Box::new(GlyxRuntime::new_with_ipc(
                                tokio_handle.clone(), Some(wc),
                                Arc::clone(&ipc_clone), window_handle, Arc::clone(&nwid),
                                Arc::clone(&shared_perf),
                                Arc::clone(&backend_registry),
                                Arc::clone(&js_plugins_arc),
                                heap_cap_mb,
                            ))
                        }
                    }
                } else {
                    Box::new(GlyxRuntime::new_with_ipc(
                        tokio_handle.clone(), Some(window_ctrl),
                        Arc::clone(&ipc_clone), window_handle, Arc::clone(&nwid),
                        Arc::clone(&shared_perf),
                        Arc::clone(&backend_registry),
                        Arc::clone(&js_plugins_arc),
                        heap_cap_mb,
                    ))
                };

                // QuickJS has no snapshot equivalent — this uses eval-from-source
                // every time, no bytecode precompilation path yet. IPC/multi-window,
                // the async-Rust-command half of backend_call, AND JS plugins
                // (backend.<name>.<fn>()) are all wired via `new_with_ipc`. Plugin
                // dev-mode hot-reload also works here — dev_mode.rs's watcher calls
                // `reload_plugin` through the engine-neutral `JsRuntime` trait, and
                // QuickJsRuntime implements it the same way V8Runtime does.
                #[cfg(feature = "quickjs")]
                let mut rt: Box<dyn glyx_runtime::JsRuntime> = Box::new(
                    glyx_runtime::QuickJsRuntime::new_with_ipc(
                        Arc::clone(&shared_perf), tokio_handle.clone(),
                        Some(Arc::clone(&window_ctrl.request_redraw)),
                        Some(window_ctrl.clone()),
                        Arc::clone(&ipc_clone), window_handle, Arc::clone(&nwid),
                        Arc::clone(&backend_registry),
                        Arc::clone(&js_plugins_arc),
                    ).expect("QuickJsRuntime::new_with_ipc")
                );

                // Set up the Canvas2D binary command buffer (or mark json mode).
                // No-op under quickjs (canvas bindings aren't ported yet).
                startup_mark("core: JS runtime object created");
                rt.init_canvas_buffers(&canvas_protocol, canvas_buffer_kb);

                rt.register_extensions(&*extensions_arc);

                // ── Single-instance deep-link listener (main window only) ──
                // Accepts IPC connections from second instances and pushes their
                // forwarded deep-link URLs into the runtime's url queue.
                if window_handle == 0 {
                    if let Some(ipc_name) = single_instance_ipc.take() {
                        let queue_clone = rt.deeplink_url_queue();

                        // F1: Build SD before spawning. The guard moves into the
                        // listener task (it's Send), so the descriptor lives as long
                        // as the pipes made with it. (It used to be dropped right
                        // after spawning: every pipe then read freed memory and
                        // failed with "The revision level is unknown".)
                        #[cfg(target_os = "windows")]
                        let sd_guard = pipe_dacl::current_user_only_sd();

                        tokio_handle.spawn(async move {
                            use tokio::io::AsyncBufReadExt;
                            #[cfg(target_os = "windows")]
                            let sd_ptr_usize = sd_guard.as_ref().map(|sd| sd.ptr as usize).unwrap_or(0);

                            #[cfg(target_os = "windows")]
                            {
                                // Windows named pipe listener loop.
                                loop {
                                    let mut opts = tokio::net::windows::named_pipe::ServerOptions::new();
                                    opts.first_pipe_instance(false)
                                        .reject_remote_clients(true);

                                    let server = if sd_ptr_usize != 0 {
                                        // SAFETY: sd_ptr_usize is the LocalAlloc'd SD kept alive
                                        // by sd_guard, which is captured by this async block.
                                        let sa = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
                                            nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
                                            lpSecurityDescriptor: sd_ptr_usize as *mut std::ffi::c_void,
                                            bInheritHandle: 0,
                                        };
                                        unsafe { opts.create_with_security_attributes_raw(
                                            &ipc_name,
                                            &sa as *const _ as *mut _,
                                        ) }
                                    } else {
                                        log::warn!("glyx: could not build user-restricted pipe DACL; pipe accessible to all local users");
                                        opts.create(&ipc_name)
                                    };
                                    let server = match server {
                                        Ok(s)  => s,
                                        Err(e) => { log::warn!("glyx: pipe create error: {e}"); return; }
                                    };
                                    if server.connect().await.is_err() { continue; }
                                    let queue = Arc::clone(&queue_clone);
                                    tokio::spawn(async move {
                                        let reader = tokio::io::BufReader::new(server);
                                        let mut lines = reader.lines();
                                        while let Ok(Some(line)) = lines.next_line().await {
                                            let url = line.trim().to_string();
                                            if !url.is_empty() {
                                                log::info!("glyx: deep-link forwarded: {}", url);
                                                queue.lock().push_back(url);
                                            }
                                        }
                                    });
                                }
                            }
                            #[cfg(not(target_os = "windows"))]
                            {
                                let listener = match tokio::net::UnixListener::bind(&ipc_name) {
                                    Ok(l)  => l,
                                    Err(e) => { log::warn!("glyx: Unix socket bind error: {e}"); return; }
                                };
                                // R2: restrict socket to current user only.
                                #[cfg(unix)]
                                {
                                    use std::os::unix::fs::PermissionsExt;
                                    let _ = std::fs::set_permissions(
                                        &ipc_name,
                                        std::fs::Permissions::from_mode(0o600),
                                    );
                                }
                                loop {
                                    match listener.accept().await {
                                        Ok((stream, _)) => {
                                            let queue = Arc::clone(&queue_clone);
                                            tokio::spawn(async move {
                                                let reader = tokio::io::BufReader::new(stream);
                                                let mut lines = reader.lines();
                                                while let Ok(Some(line)) = lines.next_line().await {
                                                    let url = line.trim().to_string();
                                                    if !url.is_empty() {
                                                        log::info!("glyx: deep-link forwarded: {}", url);
                                                        queue.lock().push_back(url);
                                                    }
                                                }
                                            });
                                        }
                                        Err(e) => log::warn!("glyx: IPC accept error: {e}"),
                                    }
                                }
                            }
                        });
                    }
                }

                // Captured so the dev-mode error overlay can show it below —
                // previously only HMR-reload errors set `last_js_error`, so a
                // syntax/eval error present from the very first launch left
                // the window blank with only a log line nobody sees. Only
                // consumed by the `dev_mode` field below, which is itself
                // `dev`-only — write-only (and warns) otherwise.
                #[cfg(feature = "dev")]
                let mut initial_eval_error: Option<String> = None;
                // Whether the app's first evaluation threw: an update on trial is not confirmed then (see update_guard).
                let mut eval_failed = false;
                // Lets the React host config keep what devtools needs (node →
                // component names) only when a devtools server is running.
                #[cfg(feature = "dev")]
                if std::env::var_os("GLYX_DEVTOOLS_PORT").is_some() {
                    let _ = rt.eval("globalThis.__glyx_devtools = true;");
                }
                startup_mark("core: JS runtime ready");
                // A release build carries the app already compiled by this very runner (QuickJS bytecode, a V8 code cache): run
                // that and skip the parse. If the runtime rejects it, the source is evaluated as before.
                let mut ran_precompiled = false;
                if let (Some(compiled), Some(js)) = ((*js_precompiled_arc).as_deref(), (*js_src_arc).as_deref()) {
                    match rt.eval_precompiled(compiled, js) {
                        Some(Ok(())) => {
                            log::info!("Window {}: JS eval complete (precompiled).", window_handle);
                            ran_precompiled = true;
                        }
                        Some(Err(e)) => log::warn!("Window {}: precompiled app rejected ({}); evaluating the source.", window_handle, e),
                        None => {}
                    }
                }
                if let (Some(js), false) = ((*js_src_arc).as_ref(), ran_precompiled) {
                    #[cfg(feature = "dev")]
                    let js = &*devtools::prepare_bundle(js);
                    match rt.eval(js) {
                        Ok(_)  => log::info!("Window {}: JS eval complete.", window_handle),
                        Err(e) => {
                            log::error!("Window {}: JS eval error: {}", window_handle, e);
                            eval_failed = true;
                            #[cfg(feature = "dev")]
                            { initial_eval_error = Some(format!("Eval error: {}", e)); }
                        }
                    }
                }

                startup_mark("core: app evaluated");
                // An update on trial (a staged bundle, a replaced executable) counts as good once the app has run clean for a while.
                if !eval_failed {
                    update_guard::confirm_healthy_soon();
                }
                // Startup is over: from here a startup-only setting refuses a runtime change (the settings read at startup have been read).
                glyx_settings::global().finish_startup();
                let win = window.clone();
                let request_redraw: Arc<dyn Fn() + Send + Sync> =
                    Arc::new(move || win.request_redraw());

                let proxy_quit_fallback = ev_proxy.clone();
                let quit_fn: Arc<dyn Fn() + Send + Sync> =
                    Arc::new(move || { let _ = proxy_quit_fallback.send_event(GlyxUserEvent::Quit); });

                // Frameless drag closure — captures the window directly.
                let drag_window_fn: Option<Arc<dyn Fn() + Send + Sync>> =
                    if !window_decorations {
                        let w_drag = Arc::clone(&window);
                        Some(Arc::new(move || { w_drag.drag_window().ok(); }))
                    } else {
                        None
                    };

                let ws = PerWindowState {
                    gpu:          present,
                    window:       Arc::clone(&window),
                    gpu_upgrade_failed: false,
                    frame_owed:         false,
                    surface_failures:   0,
                    #[cfg(feature = "canvas3d")]
                    gpu_was_upgraded: false,
                    #[cfg(feature = "canvas3d")]
                    canvas3d_last_used: None,
                    #[cfg(feature = "canvas3d")]
                    downgrade_timer_armed: false,
                    #[cfg(all(target_os = "windows", feature = "canvas3d"))]
                    d2d_3d_bridge: None,
                    #[cfg(all(target_os = "windows", feature = "canvas3d"))]
                    d2d_3d_bridge_failed: false,
                    renderer,
                    text_sys:     TextSystem::new(),
                    layout:       LayoutTree::new(),
                    runtime:      rt,
                    layout_dirty:           true,
                    layout_structure_dirty: true,
                    layout_removed:         Vec::new(),
                    layout_moved:           true,
                    positions_stale:        true,
                    resolved:               Vec::new(),
                    resolved_by_id:         Default::default(),
                    z_order:                std::collections::HashMap::new(),
                    z_order_dirty:          std::collections::HashSet::new(),
                    js_nodes:     glyx_runtime::IdMap::with_capacity_and_hasher(256, Default::default()),
                    js_root:      None,
                    transitions: std::collections::HashMap::new(),
                    scroll_springs: std::collections::HashMap::new(),
                    canvas_tweens: std::collections::HashMap::new(),
                    canvas_size: std::collections::HashMap::new(),
                    canvas_cadence: std::collections::HashMap::new(),
                    canvas_drawn: std::collections::HashMap::new(),
                    precise_scroll_frames: 0,
                    animations:  std::collections::HashMap::new(),
                    motion_clock: Default::default(),
                    images:       std::collections::HashMap::with_capacity(32),
                    image_sources: std::collections::HashMap::new(),
                    images_by_path: ByteBudgetImageCache::new(256 * 1024 * 1024),
                    image_cache_hits: 0,
                    image_cache_misses: 0,
                    canvas_pixels: canvas_cache::CanvasPixelCache::new(canvas_cache_budget),
                    scroll_drawn: std::collections::HashMap::new(),
                    frame_serial: 0,
                    label_cache:  label_cache::LabelCache::new(label_cache_pinned),
                    ui_scale:     unit_mode.scale(&window),
                    unit_mode,
                    cursor_x:     0.0,
                    cursor_y:     0.0,
                    drag_active:  false,
                    drag_start_x: 0.0,
                    drag_start_y: 0.0,
                    request_redraw: Arc::clone(&request_redraw),
                    quit_fn: Arc::clone(&quit_fn),
                    cursor_blink_on:       true,
                    cursor_blink_deadline: Instant::now() + Duration::from_millis(500),
                    cursor_was_active:     false,
                    idle_gate_frames:      0,
                    gpu_tier:              probe_tier,
                    last_idle_trim_check:  Instant::now(),
                    last_trim_reserved_bytes: 0,
                    cursor_node_rect:      None,
                    focused_node:          None,
                    focus_visible:         false,
                    shift_down:            false,
                    #[cfg(feature = "a11y")]
                    a11y_update,
                    #[cfg(feature = "a11y")]
                    a11y_dirty: true, // force the first-ever tree push
                    #[cfg(feature = "a11y")]
                    a11y_text: std::collections::HashMap::new(),
                    #[cfg(feature = "a11y")]
                    a11y_next_run_id: a11y::RUN_ID_BASE,
                    cursor_blink_tx:       None,
                    perf:          shared_perf,
                    rss_bytes:     {
                        // Spawn a background task that polls RSS every 2 s via sysinfo.
                        // This keeps the heavy OS syscall off the render thread entirely,
                        // eliminating the P99 spikes that the previous per-30-frame poll caused.
                        let rss_atomic = Arc::new(std::sync::atomic::AtomicU64::new(0));
                        let rss_clone  = Arc::clone(&rss_atomic);
                        let pid        = sysinfo::Pid::from_u32(std::process::id());
                        tokio_handle.spawn(async move {
                            let mut sys = sysinfo::System::new();
                            loop {
                                sys.refresh_processes(
                                    sysinfo::ProcessesToUpdate::Some(&[pid]), false,
                                );
                                let rss = sys.process(pid)
                                    .map(|p| p.memory())
                                    .unwrap_or(0);
                                rss_clone.store(rss, std::sync::atomic::Ordering::Relaxed);
                                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                            }
                        });
                        rss_atomic
                    },
                    gc_frame_counter: 0,
                    canvas_cmds:     std::collections::HashMap::new(),
                    #[cfg(feature = "canvas3d")]
                    canvas3d_scenes: std::collections::HashMap::new(),
                    #[cfg(feature = "canvas3d")]
                    canvas3d_dirty:  std::collections::HashSet::new(),
                    #[cfg(feature = "canvas3d")]
                    renderer_3d:     None,
                    camera_streams:  std::collections::HashMap::new(),
                    video_streams:   std::collections::HashMap::new(),
                    #[cfg(feature = "webview")]
                    webview_cap: {
                        let cap = glyx_runtime::load_caps().webview;
                        if let Some(c) = cap { unsafe { (c.init)(); } }
                        cap
                    },
                    #[cfg(feature = "webview")]
                    webview_instances: std::collections::HashMap::new(),
                    #[cfg(feature = "webview")]
                    webview_last_src:    std::collections::HashMap::new(),
                    #[cfg(feature = "webview")]
                    webview_last_bounds: std::collections::HashMap::new(),
                    #[cfg(feature = "webview")]
                    webview_hidden:      std::collections::HashSet::new(),
                    #[cfg(feature = "webview")]
                    webview_overlays:    Vec::new(),
                    // Splash only applies to the main window; secondary windows get None.
                    splash_state: if window_handle == 0 { main_splash_state.take() } else { None },
                    decorations:     window_decorations,
                    drag_window_fn,
                    scrollbar_drag:  None,
                    dirty_nodes:              std::collections::HashSet::new(),
                    descendant_cascade_nodes: std::collections::HashSet::new(),
                    layout_only_dirty:        std::collections::HashSet::new(),
                    dirty_subtrees:           std::collections::HashSet::new(),
                    prev_resolved:   Default::default(),
                    prev_visual:     std::collections::HashMap::new(),
                    scene_cache:              std::collections::HashMap::new(),
                    scene_cache_new:          std::collections::HashMap::new(),
                    boundary_scene_cache:     std::collections::HashMap::new(),
                    boundary_scene_cache_new: std::collections::HashMap::new(),
                    pipeline_cache_saved:     false,
                    adaptive_follow_up:       false,
                    #[cfg(feature = "dev")]
                    #[cfg(feature = "dev")]
                    devtools_highlight: None,
                    #[cfg(feature = "dev")]
                    damage_log: None,
                    #[cfg(feature = "dev")]
                    inspect_mode: false,
                    #[cfg(feature = "dev")]
                    inspect_events: Vec::new(),
                    #[cfg(feature = "dev")]
                    tree_version: 0,
                    #[cfg(feature = "dev")]
                    devtools_notify: None,
                    #[cfg(feature = "dev")]
                    paint_flash: false,
                    #[cfg(feature = "dev")]
                    flashes: Vec::new(),
                    #[cfg(feature = "dev")]
                    overlay_was_drawn: false,
                    #[cfg(feature = "dev")]
                    overlay_renderer: None,
                    #[cfg(feature = "dev")]
                    overlay_bbox: None,
                    #[cfg(feature = "dev")]
                    frame_details: None,
                    #[cfg(feature = "dev")]
                    gpu_screenshot: None,
                    #[cfg(feature = "dev")]
                    dev_mode: if window_handle == 0 {
                        // Hot-reload dev overlay is only wired to the main window.
                        start_dev_mode_worker(
                            Arc::clone(&request_redraw),
                            _dev_mode.clone(),
                            Arc::clone(&js_plugins_arc),
                        )
                        .map(|rx| DevModeState {
                            rx,
                            overlay_visible: false,
                            overlay_verbose: false,
                            last_reload: None,
                            last_build_message: "watching changes".to_string(),
                            ctrl_down: false,
                            shift_down: false,
                            overlay_lines:         Vec::new(),
                            overlay_next_refresh:  Instant::now(),
                            overlay_next_redraw:    Instant::now(),
                            last_js_error:          initial_eval_error,
                            error_dismissed:        None,
                            error_view:             None,
                            error_panel:            None,
                            startup_rss_bytes:      0,
                            startup_v8_total_bytes: 0,
                        })
                    } else {
                        None
                    },
                };
                windows.insert(window_handle, ws);
                window.request_redraw();

                // Kick off ffmpeg-sidecar download in the background once, on the
                // main window only.  The download is a no-op when ffmpeg is already
                // reachable via PATH or the sidecar dir.
                #[cfg(feature = "dev")]
                if window_handle == 0 {
                    crate::scene::ensure_dev_ffmpeg();
                }
            }

            // ── Resize ────────────────────────────────────────────────────
            ShellEvent::Resized { window_handle, width, height } => {
                // Minimizing reports a 0×0 size (Windows/winit). That's not a
                // layout the app should ever run at: treating it as a resize
                // clamped the surface to 1×1, re-laid out the whole tree for a
                // 1px-wide window and told JS the window was 0 wide — multiline
                // text reflowed to one word per line, and on restore that
                // collapsed layout was briefly drawn before the real size
                // arrived. Keep the last real size instead; restoring to the
                // same size is then a no-op, so nothing stale is ever shown.
                if width == 0 || height == 0 {
                    return;
                }
                if let Some(s) = windows.get_mut(&window_handle) {
                    let prev_w = s.gpu.width();
                    let prev_h = s.gpu.height();
                    s.gpu.resize(width, height);
                    // A window moved to a display with another scale (or whose scale was changed) arrives here as a resize.
                    let scale = s.unit_mode.scale(&s.window);
                    let scale_changed = (scale - s.ui_scale).abs() > 1e-4;
                    s.ui_scale = scale;
                    #[cfg(feature = "a11y")]
                    if scale_changed { s.a11y_dirty = true; }
                    if scale_changed { scene::reload_svg_images(s); }
                    if s.gpu.width() != prev_w || s.gpu.height() != prev_h || scale_changed {
                        s.layout_dirty = true;
                        // Layout units, as `getWindowSize()` answers (physical pixels unless the app asked for logical ones).
                        s.runtime.push_event(InputEvent::Resize {
                            width:  (width  as f32 / scale).round() as u32,
                            height: (height as f32 / scale).round() as u32,
                        });
                    }
                }
            }

            // ── Cursor movement ───────────────────────────────────────────
            ShellEvent::CursorMoved { window_handle, x, y } => {
                if let Some(s) = windows.get_mut(&window_handle) {
                    // The OS reports physical pixels; layout, hit tests and JavaScript use layout units (the same unless `window.units` is logical).
                    let (x, y) = (x / s.ui_scale as f64, y / s.ui_scale as f64);
                    // Devtools select mode: outline what's under the pointer;
                    // the app doesn't see the move.
                    #[cfg(feature = "dev")]
                    if s.inspect_mode {
                        s.cursor_x = x as f32;
                        s.cursor_y = y as f32;
                        let hit = hit_test_solid(s, s.cursor_x, s.cursor_y);
                        if hit != s.devtools_highlight {
                            s.devtools_highlight = hit;
                            (s.request_redraw)();
                        }
                        return;
                    }
                    let prev_x = s.cursor_x;
                    let prev_y = s.cursor_y;
                    s.cursor_x = x as f32;
                    s.cursor_y = y as f32;
                    let target = hit_test_solid(s, s.cursor_x, s.cursor_y);
                    // Coalescing push (Work Item 10) — see
                    // `JsRuntime::push_cursor_moved`'s doc comment. Collapses
                    // multiple cursor moves arriving within one rendered
                    // frame into a single queued event instead of one per
                    // native motion notification.
                    s.runtime.push_cursor_moved(s.cursor_x, s.cursor_y, target);

                    // Scrollbar thumb drag
                    if let Some(ref drag) = s.scrollbar_drag {
                        let along = if drag.horizontal { x as f64 } else { y as f64 };
                        let mouse_delta = along - drag.start_mouse;
                        let drag_range = drag.track_len - drag.thumb_len;
                        if drag_range > 0.0 && drag.scroll_range > 0.0 {
                            let ratio = drag.scroll_range / drag_range;
                            let new_scroll =
                                (drag.start_scroll + mouse_delta * ratio).clamp(0.0, drag.scroll_range) as f32;
                            s.runtime.push_event(if drag.horizontal {
                                InputEvent::ScrollbarDragX { node_id: drag.node_id, scroll_x: new_scroll }
                            } else {
                                InputEvent::ScrollbarDrag { node_id: drag.node_id, scroll_y: new_scroll }
                            });
                        }
                    }

                    if s.drag_active {
                        s.runtime.push_event(InputEvent::DragMove {
                            x: s.cursor_x,
                            y: s.cursor_y,
                            dx: s.cursor_x - prev_x,
                            dy: s.cursor_y - prev_y,
                        });
                    }
                    (s.request_redraw)();
                }
            }

            // ── Mouse button ──────────────────────────────────────────────
            ShellEvent::MouseInput { window_handle, button, pressed } => {
                if let Some(s) = windows.get_mut(&window_handle) {
                    // Devtools select mode: a left click picks the element
                    // under the pointer instead of reaching the app.
                    #[cfg(feature = "dev")]
                    if s.inspect_mode {
                        if pressed && button == 0 {
                            if let Some(hit) = hit_test_solid(s, s.cursor_x, s.cursor_y) {
                                s.inspect_events.push(crate::state::InspectEvent::Picked(hit));
                                (s.request_redraw)();
                            }
                        }
                        return;
                    }
                    // Matches JS clearing the ring on any click (events.ts).
                    if pressed { s.focus_visible = false; }
                    // A click on the error overlay's panel opens the place the error names in the editor (the app does not see it).
                    #[cfg(feature = "dev")]
                    if button == 0 && pressed {
                        if let Some(dev) = s.dev_mode.as_ref() {
                            if let (Some(_), Some([px, py, pw, ph])) = (dev_mode::visible_error(dev), dev.error_panel) {
                                let (cx, cy) = (s.cursor_x as f64, s.cursor_y as f64);
                                if cx >= px && cx <= px + pw && cy >= py && cy <= py + ph {
                                    dev_mode::open_error_in_editor(dev);
                                    return;
                                }
                            }
                        }
                    }
                    // Native fallback close control (see CLOSE_BTN_SIZE doc)
                    // — only live when JS has never rendered anything, so it
                    // can never intercept a real app's own clicks.
                    if button == 0 && pressed && !s.decorations && s.js_root.is_none() {
                        let win_w = s.gpu.width() as f32 / s.ui_scale;
                        let btn = CLOSE_BTN_SIZE as f32;
                        if s.cursor_x >= win_w - btn && s.cursor_x <= win_w
                            && s.cursor_y >= 0.0 && s.cursor_y <= btn {
                            (s.quit_fn)();
                            return;
                        }
                    }

                    // When frameless and left button pressed: check for a glyxDraggable
                    // node under the cursor. If found, initiate an OS window drag and
                    // skip the normal DragStart event so JS sliders/etc. aren't affected.
                    if button == 0 && pressed && !s.decorations {
                        if let Some(ref drag_fn) = s.drag_window_fn.clone() {
                            let cx = s.cursor_x;
                            let cy = s.cursor_y;
                            let hit = {
                                let layout_cache = s.runtime.layout_cache();
                                let cache = layout_cache.lock();
                                s.js_nodes.iter().any(|(&id, node)| {
                                    node.props.draggable == Some(true)
                                        && cache.get(&id).map_or(false, |&[x, y, w, h]| {
                                            cx >= x && cx <= x + w && cy >= y && cy <= y + h
                                        })
                                        // Skip drag if a Pressable descendant is under cursor.
                                        // Clicking a button inside the title bar should press
                                        // the button, not drag the window.
                                        && !has_pressable_descendant_at(id, cx, cy, &s.js_nodes, &cache)
                                })
                            };
                            if hit {
                                drag_fn();
                                // Still send MouseButton so onPressIn handlers fire, but
                                // do NOT start a DragStart — the OS owns this drag now.
                                let target = hit_test_solid(s, cx, cy);
                                s.runtime.push_event(InputEvent::MouseButton {
                                    x: cx, y: cy, button, pressed, target,
                                });
                                return;
                            }
                        }
                    }

                    // ── Scrollbar thumb drag ─────────────────────────────
                    if button == 0 {
                        if pressed {
                            // Clear any stale drag (e.g. from focus loss).
                            s.scrollbar_drag = None;
                            if let Some(drag) = try_start_scrollbar_drag(s) {
                                s.scrollbar_drag = Some(drag);
                                return;
                            }
                        } else if s.scrollbar_drag.take().is_some() {
                            return;
                        }
                    }

                    let target = hit_test_solid(s, s.cursor_x, s.cursor_y);
                    s.runtime.push_event(InputEvent::MouseButton {
                        x: s.cursor_x, y: s.cursor_y, button, pressed, target,
                    });
                    // Track left-button drag state (button == 0).
                    if button == 0 {
                        if pressed {
                            s.drag_active  = true;
                            s.drag_start_x = s.cursor_x;
                            s.drag_start_y = s.cursor_y;
                            s.runtime.push_event(InputEvent::DragStart {
                                x: s.cursor_x, y: s.cursor_y,
                            });
                        } else if s.drag_active {
                            s.drag_active = false;
                            s.runtime.push_event(InputEvent::DragEnd {
                                x: s.cursor_x, y: s.cursor_y,
                            });
                        }
                    }
                }
            }

            // ── Keyboard ──────────────────────────────────────────────────
            ShellEvent::KeyInput { window_handle, key, text, pressed } => {
                if let Some(s) = windows.get_mut(&window_handle) {
                    // Devtools select mode: Escape cancels it; other keys
                    // don't reach the app meanwhile.
                    #[cfg(feature = "dev")]
                    if s.inspect_mode {
                        if pressed && key == "Escape" {
                            s.inspect_events.push(crate::state::InspectEvent::Cancelled);
                            (s.request_redraw)();
                        }
                        return;
                    }
                    // Same native fallback as the close control drawn/hit-tested
                    // above: Escape closes the app, but only while JS has never
                    // rendered a scene — never intercepts a real app's own
                    // Escape handling once it's actually running.
                    if key.as_str() == "Escape" && pressed && !s.decorations && s.js_root.is_none() {
                        (s.quit_fn)();
                        return;
                    }

                    match key.as_str() {
                        "ShiftLeft" | "ShiftRight" => s.shift_down = pressed,
                        "Tab" if pressed => {
                            if let Some(root) = s.js_root {
                                let mut order = focus_order(&s.js_nodes, root);
                                // Reorder into visual (top-to-bottom, left-to-right)
                                // order — the raw BFS order follows scene-graph
                                // child-list order, which doesn't reliably match
                                // on-screen layout (e.g. a toolbar row can sit
                                // after a sibling list container there despite
                                // rendering above it).
                                let positions: std::collections::HashMap<u32, (f32, f32)> = order
                                    .iter()
                                    .filter_map(|&id| {
                                        let node = s.js_nodes.get(&id)?;
                                        let rl = s.resolved_rect(node.layout_id?)?;
                                        Some((id, (rl.y, rl.x)))
                                    })
                                    .collect();
                                sort_by_position(&mut order, &positions);
                                let target = next_focus(&order, s.focused_node, s.shift_down);
                                if target != s.focused_node {
                                    s.focused_node = target;
                                    s.window.set_ime_allowed(target.is_some());
                                    // Reuses the same event JS already handles for
                                    // AT-driven focus moves (see events.ts's
                                    // 'accessibilityFocus' case, which calls the JS
                                    // focus tracker's `setFocus` so onFocus/styling
                                    // fire) — Tab navigation needs identical JS-side
                                    // behavior and shouldn't require the `a11y`
                                    // feature to work.
                                    s.focus_visible = target.is_some();
                                    if let Some(id) = target {
                                        s.runtime.push_event(InputEvent::AccessibilityFocus { node_id: id });
                                        reveal_focus_if_needed(s, id);
                                    }
                                    #[cfg(feature = "a11y")]
                                    { s.a11y_dirty = true; }
                                    (s.request_redraw)();
                                }
                            }
                        }
                        _ => {}
                    }

                    // The error overlay takes Escape (dismiss) and Enter (open the place in the editor) while it is up, and the app
                    // does not see them.
                    #[cfg(feature = "dev")]
                    let mut consumed_by_error_overlay = false;
                    #[cfg(feature = "dev")]
                    if let Some(dev) = s.dev_mode.as_mut() {
                        match key.as_str() {
                            "Escape" if pressed && dev_mode::visible_error(dev).is_some() => {
                                dev.error_dismissed = dev.last_js_error.clone();
                                consumed_by_error_overlay = true;
                                (s.request_redraw)();
                            }
                            "Enter" | "NumpadEnter" if pressed && dev_mode::visible_error(dev).is_some() => {
                                dev_mode::open_error_in_editor(dev);
                                consumed_by_error_overlay = true;
                            }
                            "ControlLeft" | "ControlRight" => dev.ctrl_down = pressed,
                            "ShiftLeft" | "ShiftRight"     => dev.shift_down = pressed,
                            "KeyD" if pressed && dev.ctrl_down && dev.shift_down => {
                                // Cycle: hidden → compact → verbose → hidden
                                match (dev.overlay_visible, dev.overlay_verbose) {
                                    (false, _)     => { dev.overlay_visible = true;  dev.overlay_verbose = false; }
                                    (true, false)  => { dev.overlay_verbose = true; }
                                    (true, true)   => { dev.overlay_visible = false; dev.overlay_verbose = false; }
                                }
                                (s.request_redraw)();
                            }
                            "KeyC" if pressed && dev.ctrl_down && dev.last_js_error.is_some() => {
                                #[cfg(feature = "dev")]
                                if let Some(ref err) = dev.last_js_error.clone() {
                                    if let Ok(mut cb) = arboard::Clipboard::new() {
                                        let _ = cb.set_text(err.clone());
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    #[cfg(feature = "dev")]
                    if consumed_by_error_overlay { return; }
                    s.runtime.push_event(InputEvent::KeyInput { key, text, pressed });
                }
            }

            // ── Accessibility action requests (screen reader, etc.) ──────
            #[cfg(feature = "a11y")]
            ShellEvent::AccessibilityAction { window_handle, target, action, numeric_value, text_selection } => {
                if let Some(s) = windows.get_mut(&window_handle) {
                    match action.as_str() {
                        "focus" => {
                            if s.js_nodes.contains_key(&target) {
                                s.focused_node = Some(target);
                                s.focus_visible = true;
                                s.window.set_ime_allowed(true);
                                s.runtime.push_event(InputEvent::AccessibilityFocus { node_id: target });
                                reveal_focus_if_needed(s, target);
                                // This path bypasses apply_scene_commands (which
                                // marks a11y_dirty for SceneCommand-driven focus
                                // changes), so the AT-driven focus move would
                                // otherwise never get re-announced until an
                                // unrelated scene command happened to fire.
                                s.a11y_dirty = true;
                                (s.request_redraw)();
                            }
                        }
                        "click" => {
                            if let Some(node) = s.js_nodes.get(&target) {
                                if let Some(layout_id) = node.layout_id {
                                    if let Some(rl) = s.resolved_rect(layout_id) {
                                        let cx = rl.x + rl.width  / 2.0;
                                        let cy = rl.y + rl.height / 2.0;
                                        // AT-driven click already names its target explicitly —
                                        // no need to hit-test a point we picked ourselves.
                                        s.runtime.push_event(InputEvent::MouseButton { x: cx, y: cy, button: 0, pressed: true, target: Some(target) });
                                        s.runtime.push_event(InputEvent::MouseButton { x: cx, y: cy, button: 0, pressed: false, target: Some(target) });
                                        (s.request_redraw)();
                                    }
                                }
                            }
                        }
                        // Increment/Decrement/SetValue/Expand/Collapse don't
                        // have a generic scene-graph meaning (unlike click,
                        // which is just a synthesized mouse event) — the
                        // actual behavior lives in the JS control (e.g.
                        // Slider knows its own step; an accordion knows what
                        // "expanded" should render as), so these are just
                        // forwarded for JS's a11yValueRegistry to act on.
                        // Screen reader moved/extended the selection in a text
                        // field. Positions name AccessKit text-run nodes, which
                        // only the field that built them can map back — try
                        // the target first (usually the field itself), then
                        // every exposed field (the target can be a run node).
                        "setTextSelection" => {
                            if let Some(sel) = text_selection {
                                let candidates: Vec<u32> = std::iter::once(target)
                                    .chain(s.a11y_text.keys().copied().filter(|&f| f != target))
                                    .collect();
                                for field in candidates {
                                    if let Some((anchor, focus)) = a11y::selection_from_access(s, field, &sel) {
                                        s.runtime.push_event(InputEvent::AccessibilityTextSelection {
                                            node_id: field, anchor, focus,
                                        });
                                        s.a11y_dirty = true;
                                        (s.request_redraw)();
                                        break;
                                    }
                                }
                            }
                        }
                        "increment" | "decrement" | "setValue" | "expand" | "collapse" => {
                            if s.js_nodes.contains_key(&target) {
                                s.runtime.push_event(InputEvent::AccessibilityValueChange {
                                    node_id: target,
                                    action: action.clone(),
                                    numeric_value,
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }

            // ── IME (CJK/etc composition) ────────────────────────────────
            // Only forwarded to JS when a node currently has keyboard focus —
            // matches the OS's own behavior of routing IME to the focused
            // control, and avoids composition events reaching JS with no
            // target to attach to.
            ShellEvent::Ime { window_handle, kind, text, cursor } => {
                if let Some(s) = windows.get_mut(&window_handle) {
                    if s.focused_node.is_some() {
                        let (cursor_start, cursor_end) = match cursor {
                            Some((a, b)) => (Some(a), Some(b)),
                            None => (None, None),
                        };
                        s.runtime.push_event(InputEvent::Ime { kind, text, cursor_start, cursor_end });
                    }
                }
            }

            // ── Scroll ────────────────────────────────────────────────────
            ShellEvent::Scroll { window_handle, delta_x, delta_y, precise } => {
                if let Some(s) = windows.get_mut(&window_handle) {
                    // The JS handler runs on the next frame, and React may commit
                    // the new offset a frame after that: hold across a few frames.
                    s.precise_scroll_frames = if precise { scene::PRECISE_SCROLL_FRAMES } else { 0 };
                    let (delta_x, delta_y) = if precise { (delta_x / s.ui_scale, delta_y / s.ui_scale) } else { (delta_x, delta_y) };
                    s.runtime.push_event(InputEvent::Scroll { delta_x, delta_y });
                }
            }

            // ── Draw ──────────────────────────────────────────────────────
            ShellEvent::Wake => {
                #[cfg(feature = "dev")]
                if let Some(d) = devtools.as_mut() { d.pump(&mut windows); }
            }
            ShellEvent::RedrawRequested { window_handle } => {
                {
                    static FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !FIRST.swap(true, std::sync::atomic::Ordering::Relaxed) { startup_mark("core: first redraw requested"); }
                }
                #[cfg(feature = "dev")]
                if let Some(d) = devtools.as_mut() { d.pump(&mut windows); }
                let Some(s) = windows.get_mut(&window_handle) else { return };

                #[cfg(feature = "dev")]
                handle_dev_build_events(s, window_handle);

                // ── Perf: wall-clock frame time ───────────────────────────
                let frame_start = Instant::now();
                let frame_time_ms = {
                    let perf = s.perf.lock();
                    if let Some(prev) = perf.last_frame_at {
                        (frame_start - prev).as_secs_f64() * 1000.0
                    } else {
                        0.0
                    }
                };

                // 0. Drain page→JS webview messages (window.ipc.postMessage from
                // inside each webview) BEFORE the JS tick below, so a message that
                // just arrived (and woke this frame via InvalidateRect — see
                // glyx-cap-webview's wake_parent) is visible to THIS frame's
                // __glyx_webview_poll() call, not next frame's. Draining this after
                // frame_tick (where the video-events queue is drained, for example)
                // is fine for continuous streams but introduces a one-frame lag for
                // discrete click-triggered messages, which IS perceptible.
                #[cfg(feature = "webview")]
                if let Some(cap) = s.webview_cap {
                    let mut buf = vec![0u8; 64 * 1024];
                    for (&id, &handle) in s.webview_instances.iter() {
                        let mut out_len: usize = 0;
                        unsafe {
                            (cap.poll_messages)(handle, buf.as_mut_ptr(), &mut out_len, buf.len());
                        }
                        if out_len == 0 { continue; }
                        let Ok(json) = std::str::from_utf8(&buf[..out_len]) else { continue };
                        let Ok(messages) = serde_json::from_str::<Vec<String>>(json) else { continue };
                        if messages.is_empty() { continue; }
                        let webview_events = s.runtime.webview_events();
                        let mut events = webview_events.lock();
                        for msg in messages {
                            let Ok(wrapped) = serde_json::to_string(&serde_json::json!({ "id": id, "message": msg })) else { continue };
                            events.push_back(wrapped);
                        }
                    }
                }

                // 1. Resolve async JS Promises.
                s.runtime.tick();

                // 2. Pre-frame scene commands (initial mount, async completions).
                let pre_commands = s.runtime.drain_scene_commands();
                let pre_changed  = apply_scene_commands(s, pre_commands);

                // 3. JS frame callback — dispatchEvents, React state updates.
                let js_start = Instant::now();
                let frame_tick_err = s.runtime.frame_tick();
                let js_time_ms = js_start.elapsed().as_secs_f64() * 1000.0;

                // An uncaught exception here never reaches JS's own
                // `globalThis.onerror` shim (nothing in either engine fires
                // that global for engine-caught errors) — so this is the
                // only place a JS crash gets persisted in a release build.
                // Runs in every build, not just dev; see record_js_crash's docs.
                if let Some(err) = &frame_tick_err {
                    glyx_runtime::bindings::record_js_crash(err, "frame_tick");
                }

                // In dev mode, also surface JS exceptions as a visual overlay.
                #[cfg(feature = "dev")]
                if let Some(err) = frame_tick_err {
                    if let Some(dev) = s.dev_mode.as_mut() {
                        // The overlay only has room for part of it; the
                        // terminal always gets the whole error, once.
                        if dev.last_js_error.as_deref() != Some(err.as_str()) {
                            log::error!("[JS] uncaught error:\n{err}");
                            // …and to the console feed, so DevTools' Console shows it.
                            glyx_runtime::log_bus::publish(Some(window_handle), &format!("[error] Uncaught {err}"));
                        }
                        dev.last_js_error = Some(err);
                    }
                }
                #[cfg(not(feature = "dev"))]
                let _ = frame_tick_err;

                // 3b. Drain jobs/microtasks scheduled *during* step 3's JS callback
                // (e.g. React's `scheduleMicrotask` — `Promise.resolve().then(fn)` —
                // used for passive-effect flushing, or any `.then()` chain that
                // resolves synchronously mid-callback). V8 auto-runs microtasks at
                // each callback boundary, so step 3 alone is enough there; QuickJS
                // requires an explicit `execute_pending_job()` drain (step 1's
                // `tick()` only covers jobs pending *before* this frame ran). Without
                // this, a microtask scheduled mid-frame sits queued until some
                // *other* trigger causes another frame — nothing does that when the
                // app is otherwise idle, so QuickJS apps would stall (observed:
                // frames only advanced while the mouse moved over the window, since
                // CursorMoved incidentally requests a redraw that ran step 1 again).
                s.runtime.tick();

                // 4. Post-frame commands (React re-renders from step 3 events).
                let post_commands = s.runtime.drain_scene_commands();
                let post_changed  = apply_scene_commands(s, post_commands);
                s.precise_scroll_frames = s.precise_scroll_frames.saturating_sub(1);

                // 4b. Advance any active property transitions and keyframe
                // animations (@glyx-dev/motion) —
                // Rust-owned interpolation, no JS re-entry. If any are still
                // running after this tick, force this frame to render and
                // schedule the next one (nothing else would wake the loop).
                // Smooth-scroll springs ride the same frame loop.
                let scroll_active = scene::tick_scroll(s);
                // Canvas tweens too (a chart easing toward its new data).
                let canvas_active = scene::tick_canvas(s);
                let transitions_active = tick_transitions(s) | scroll_active | canvas_active;
                if transitions_active {
                    (s.request_redraw)();
                }

                // 5a. Pull latest camera frames and dirty only the nodes displaying them.
                let mut updated_camera_handles: Vec<u32> = Vec::new();
                for (handle_id, stream) in s.camera_streams.iter_mut() {
                    if let Some((w, h, data)) = stream.frame_buf.lock().take() {
                        // Shared with the camera thread's pool, which reuses the bytes once this image is replaced.
                        stream.latest_image = Some(peniko::ImageData {
                            data: peniko::Blob::new(data),
                            format: peniko::ImageFormat::Rgba8,
                            alpha_type: peniko::ImageAlphaType::Alpha,
                            width: w, height: h,
                        });
                        updated_camera_handles.push(*handle_id);
                    }
                }
                // 5b. Pull latest video frames and dirty only the nodes displaying them.
                // Also drain video events into the runtime's video_events queue.
                let mut updated_video_handles: Vec<u32> = Vec::new();
                for (handle_id, stream) in s.video_streams.iter_mut() {
                    if let Some((w, h, data)) = stream.frame_buf.lock().take() {
                        // The bytes are shared with the decode thread's pool, which reuses them once this image is replaced.
                        stream.latest_image = Some(peniko::ImageData {
                            data: peniko::Blob::new(data),
                            format: peniko::ImageFormat::Rgba8,
                            alpha_type: peniko::ImageAlphaType::Alpha,
                            width: w, height: h,
                        });
                        updated_video_handles.push(*handle_id);
                    }
                    let pending: Vec<_> = stream.events.lock().drain(..).collect();
                    if !pending.is_empty() {
                        let video_events = s.runtime.video_events();
                        let mut ve = video_events.lock();
                        ve.extend(pending);
                    }
                }
                let media_changed = !updated_camera_handles.is_empty() || !updated_video_handles.is_empty();
                // Collect media-node IDs into a local vec first to avoid a simultaneous
                // shared borrow of js_nodes and mutable borrow of dirty_nodes.
                if media_changed {
                    let media_dirty: Vec<u32> = s.js_nodes.iter()
                        .filter_map(|(&nid, node)| {
                            let cam_hit = node.props.camera_handle
                                .map_or(false, |h| updated_camera_handles.contains(&h));
                            let vid_hit = node.props.video_handle
                                .map_or(false, |h| updated_video_handles.contains(&h));
                            if cam_hit || vid_hit { Some(nid) } else { None }
                        })
                        .collect();
                    for nid in media_dirty { s.dirty_nodes.insert(nid); }
                }

                // 5. Single layout pass.
                let layout_start = Instant::now();
                recompute_layout(s);
                {
                    static FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !FIRST.swap(true, std::sync::atomic::Ordering::Relaxed) { startup_mark("core: first frame: layout done"); }
                }
                // Detect any position/size changes that cascaded out of layout and
                // add them to dirty_nodes before building the dirty subtree set.
                update_dirty_from_layout(s);
                // Rebuild any stale z-sorted child lists before render touches them.
                reconcile_z_order(s);
                build_dirty_subtrees(s);
                let layout_time_ms = layout_start.elapsed().as_secs_f64() * 1000.0;

                // Placeholder for gpu_time_ms; set after render_frame+present below.
                let perf_snapshot_pre = (frame_time_ms, js_time_ms, layout_time_ms);
                let perf_node_count   = s.js_nodes.len();

                // 6. Scroll-adjusted positions for next frame's hit-testing.
                update_scroll_positions(s);

                // 6b. Cursor blink phase — only relevant when a TextInput was visible
                //     last frame.  Skipping when no cursor is active avoids a forced
                //     full GPU render every 500 ms for apps with no focused text field.
                let now = Instant::now();
                let blink_changed = if s.cursor_was_active && now >= s.cursor_blink_deadline {
                    s.cursor_blink_on       = !s.cursor_blink_on;
                    s.cursor_blink_deadline = now + Duration::from_millis(500);
                    true
                } else {
                    false
                };

                // ── Frame gate ────────────────────────────────────────────────
                // Skip GPU work entirely when nothing changed visually.
                //
                // Two-level decision:
                //   • Release: nothing changed → return immediately, no GPU work.
                //   • Dev: overlay timer fires every ~50ms regardless of scene changes.
                //     Full Vello render only when scene changed OR overlay text is due
                //     for its 250ms refresh.  All other overlay-timer ticks blit the
                //     previous frame — skipping all 35 compute passes.
                // A Vello frame drawn before its scratch-buffer counters were seen may be missing content. Read them without drawing;
                // render again only if the frame did not fit (or could not ask for them). Still in flight: look again in 4 ms.
                let follow_up_render = s.adaptive_follow_up && {
                    let check = match &s.gpu {
                        Present::Gpu(gpu) => s.renderer.check_follow_up(&gpu.device),
                        _ => glyx_renderer::FollowUp::Settled,
                    };
                    match check {
                        glyx_renderer::FollowUp::Settled => { s.adaptive_follow_up = false; false }
                        glyx_renderer::FollowUp::Redraw  => true,
                        glyx_renderer::FollowUp::Pending => {
                            let req = Arc::clone(&s.request_redraw);
                            tokio_handle.spawn(async move {
                                tokio::time::sleep(Duration::from_millis(4)).await;
                                req();
                            });
                            false
                        }
                    }
                };
                let scene_needs_gpu = pre_changed || post_changed || transitions_active || media_changed || blink_changed || s.frame_owed
                    || follow_up_render;

                // Release: skip entirely when nothing changed.
                #[cfg(not(feature = "dev"))]
                if !scene_needs_gpu {
                    // Defense in depth against a stray/self-rearming timer keeping
                    // the loop awake on an otherwise-static screen: after enough
                    // consecutive no-op frames, reclaim Vello's scratch buffer pool
                    // the same way occlusion/focus-loss already do. Re-fires every
                    // IDLE_GATE_TRIM_THRESHOLD frames, not just once per streak.
                    const IDLE_GATE_TRIM_THRESHOLD: u32 = 120;
                    s.idle_gate_frames = s.idle_gate_frames.saturating_add(1);
                    let mut should_trim = s.idle_gate_frames % IDLE_GATE_TRIM_THRESHOLD == 0;

                    // Wall-clock check, independent of the frame streak above: a
                    // screen with a focused blinking text cursor forces a real
                    // render every ~500ms (blink_changed), which resets
                    // idle_gate_frames well before it reaches the streak
                    // threshold — that screen would otherwise never trim. Scaled
                    // by GPU tier: integrated/none tiers pay real system RAM for
                    // the pool and get checked often; discrete tiers have their
                    // own VRAM budget and are checked rarely.
                    let trim_check_interval = match s.gpu_tier {
                        glyx_gpu::GpuTier::Integrated | glyx_gpu::GpuTier::None => Duration::from_secs(2),
                        glyx_gpu::GpuTier::DiscreteIntel | glyx_gpu::GpuTier::Discrete => Duration::from_secs(15),
                    };
                    if now.duration_since(s.last_idle_trim_check) >= trim_check_interval {
                        s.last_idle_trim_check = now;
                        // Only actually trim if the reserved pool has grown
                        // meaningfully since the last trim — skips the
                        // reallocation cost on a pool that's already small and
                        // stable (memory_counters() is atomic reads, cheap to
                        // call on every check either way).
                        const TRIM_GROWTH_MARGIN_BYTES: u64 = 24 * 1024 * 1024;
                        let (_, _, reserved, _, _) = s.gpu.memory_counters();
                        if reserved >= s.last_trim_reserved_bytes.saturating_add(TRIM_GROWTH_MARGIN_BYTES) {
                            should_trim = true;
                        }
                    }

                    if should_trim {
                        s.renderer.trim_resources();
                        shrink_oversized_collections(s);
                        if let Present::Gpu(gpu) = &s.gpu { gpu.poll(); }
                        let (_, _, reserved_after, _, _) = s.gpu.memory_counters();
                        s.last_trim_reserved_bytes = reserved_after;
                    }
                    return;
                }
                #[cfg(not(feature = "dev"))]
                { s.idle_gate_frames = 0; }

                // Dev overlays on the CPU renderer are drawn into their own layer and composited when the frame is presented, so
                // they never decide whether the app is rendered; on the other renderers they are drawn into the app's frame.
                #[cfg(feature = "dev")]
                let overlay_layer = matches!(s.gpu, Present::Soft(_)) && matches!(s.renderer, glyx_renderer::AnyRenderer::TinySkia(_));
                #[cfg(not(feature = "dev"))]
                #[allow(unused_variables)]
                let overlay_layer = false;

                // Dev: compute whether a full render is actually required.
                #[cfg(feature = "dev")]
                let needs_full_render = {
                    // The overlay's text only exists while the overlay is up (`draw_dev_overlay` returns
                    // first otherwise), so a hidden overlay has no text to refresh: without this check its
                    // empty line list read as "first draw" and every timer wake-up repainted the whole window.
                    let overlay_refresh_due = s.dev_mode.as_ref().map(|d| {
                        (d.overlay_visible
                            && (d.overlay_lines.is_empty()               // first overlay draw
                                || Instant::now() >= d.overlay_next_refresh)) // 250ms text refresh
                        || dev_mode::visible_error(d).is_some()      // error banner active
                    }).unwrap_or(false);
                    scene_needs_gpu
                        // Devtools overlays draw on top of the scene: render
                        // while one is up, and once more after (to clear it).
                        || (!overlay_layer
                            && (overlay_refresh_due
                                || s.devtools_highlight.is_some() || !s.flashes.is_empty() || s.overlay_was_drawn))
                };
                #[cfg(not(feature = "dev"))]
                let _needs_full_render = true;

                // 7. Acquire swapchain texture (wgpu present path only; soft
                //    present writes straight into the OS surface buffer).
                if matches!(&s.gpu, Present::Gpu(gpu) if gpu.is_hung()) {
                    s.frame_owed = true;
                    if fall_back_to_cpu(s, window_bg, "the GPU stopped responding") { (s.request_redraw)(); }
                    return;
                }
                // Try again soon rather than at once: a surface that keeps failing must not spin the event loop.
                let retry_soon = |req: &Arc<dyn Fn() + Send + Sync>| {
                    let req = Arc::clone(req);
                    tokio_handle.spawn(async move {
                        tokio::time::sleep(Duration::from_millis(16)).await;
                        req();
                    });
                };
                let acquired = match &s.gpu {
                    Present::Gpu(gpu) => Some(gpu.current_texture()),
                    _ => None,
                };
                let texture = match acquired {
                    None => None,
                    Some(glyx_gpu::Acquired::Ready(t)) => { s.surface_failures = 0; Some(t) }
                    // Drawn when the window is visible again (`ShellEvent::Occluded`).
                    Some(glyx_gpu::Acquired::Occluded) => { s.frame_owed = true; return; }
                    Some(glyx_gpu::Acquired::Busy) => { retry_soon(&s.request_redraw); s.frame_owed = true; return; }
                    // Outdated, lost or invalid: repaired below, but a surface that fails again straight after every repair would retry
                    // every 16 ms for good. After a few in a row the window moves to the CPU renderer instead.
                    Some(failure) => {
                        s.surface_failures = s.surface_failures.saturating_add(1);
                        s.frame_owed = true;
                        if s.surface_failures >= SURFACE_FAILURE_LIMIT {
                            if fall_back_to_cpu(s, window_bg, "its GPU surface kept failing") { (s.request_redraw)(); }
                            return;
                        }
                        // Said once per run of failures, not every frame of it.
                        let first = s.surface_failures == 1;
                        if let Present::Gpu(gpu) = &mut s.gpu {
                            match failure {
                                glyx_gpu::Acquired::Outdated => {
                                    if first { log::warn!("Surface outdated; reconfiguring."); }
                                    gpu.reconfigure();
                                }
                                glyx_gpu::Acquired::Lost => {
                                    if first { log::warn!("Surface lost; creating it again."); }
                                    // On failure the context is marked hung, and the next frame moves the window to the CPU renderer.
                                    gpu.recreate_surface();
                                }
                                _ => if first { log::warn!("wgpu raised a validation error while acquiring the frame texture; skipping the frame."); },
                            }
                        }
                        retry_soon(&s.request_redraw);
                        return;
                    }
                };
                s.frame_owed = false;

                // ── Overlay timer reschedule ───────────────────────────────────
                // Placed here — before any early return — so the timer keeps
                // firing on blit-only frames and static apps don't freeze.
                #[cfg(feature = "dev")]
                if let Some(dev) = s.dev_mode.as_mut() {
                    if dev.overlay_visible {
                        let now = Instant::now();
                        if now >= dev.overlay_next_redraw {
                            dev.overlay_next_redraw = now + Duration::from_millis(200);
                            let req = Arc::clone(&s.request_redraw);
                            tokio_handle.spawn(async move {
                                tokio::time::sleep(Duration::from_millis(200)).await;
                                req();
                            });
                        }
                    }
                }

                // ── Fast path: blit cached frame ──────────────────────────────
                // Neither the scene nor the overlay text changed.  Re-blit the
                // previous rendered frame — skips all Vello compute passes and
                // TinySkia CPU rasterization + write_texture upload.
                //
                // Guard: `pipeline_cache_saved` is set after the first successful
                // render_frame(), so the upload texture / Vello target always
                // holds a valid image when we enter this path.
                // `!scene_cache.is_empty()` covers the Vello-specific case where
                // pipeline_cache_saved is unavailable (shouldn't happen, but safe).
                //
                // Without this fix, TinySkia (supports_caching=false) never
                // populates scene_cache, so the old guard was always false and
                // TinySkia ran a full 60fps re-rasterize even on static screens.
                // Direct2D has no cached-frame blit yet (Phase 1) — always
                // take the full-render path there rather than risk presenting
                // a stale/nonexistent cached frame.
                #[cfg(all(feature = "dev", target_os = "windows"))]
                let direct2d_active = matches!(s.gpu, Present::Direct2D(_));
                #[cfg(all(feature = "dev", not(target_os = "windows")))]
                let direct2d_active = false;

                // A 3D canvas is drawn onto the swapchain image after the scene, and the cached frame has none of it: re-blitting
                // that frame on an overlay-timer tick made the 3D view vanish for that frame (it flickered in `glyx dev`).
                #[cfg(all(feature = "dev", feature = "canvas3d"))]
                let has_3d = !s.canvas3d_scenes.is_empty();
                #[cfg(all(feature = "dev", not(feature = "canvas3d")))]
                let has_3d = false;
                #[cfg(feature = "dev")]
                if !needs_full_render && !direct2d_active && !has_3d
                    && (s.pipeline_cache_saved || !s.scene_cache.is_empty()) {
                    // Stamp last_frame_at so FPS reflects the visual refresh rate
                    // (~20fps from the overlay timer), not the full-render rate (~4fps).
                    s.perf.lock().last_frame_at = Some(frame_start);
                    if overlay_layer { dev_mode::render_overlay_layer(s); }
                    let overlay = dev_mode::overlay_pixels(&s.overlay_renderer, s.overlay_bbox);
                    match &mut s.gpu {
                        Present::Gpu(gpu) => {
                            let texture = texture.expect("wgpu path always acquires a texture");
                            if let Err(e) = s.renderer.blit_cached_frame(gpu, &texture) {
                                log::warn!("blit_cached_frame: {e}");
                            } else {
                                #[cfg(feature = "dev")]
                                capture_gpu_screenshot(&mut s.gpu_screenshot, gpu, &texture);
                                texture.present();
                                gpu.poll();
                            }
                        }
                        Present::Soft(sp) => sp.re_present(overlay),
                        #[cfg(target_os = "windows")]
                        Present::Direct2D(_) => unreachable!("excluded via direct2d_active guard above"),
                    }
                    return;
                }

                // 9. Render JS scene graph.
                // Sync renderer dims before begin_frame — TinySkia creates
                // its per-frame buffer at their stored size; if the window was
                // just maximized/resized, Resized only updated gpu, not the renderer.
                s.renderer.notify_resize(s.gpu.width().max(1), s.gpu.height().max(1));

                // Sample each active transition once, fresh every frame — this
                // is the actual interpolation step. Shared by the damage
                // analysis and the renderer so both see the same values.
                let now = s.motion_clock.now();
                let mut motion_overrides: std::collections::HashMap<u32, motion::Overrides> = s.transitions
                    .iter()
                    .map(|(&id, t)| (id, t.sample(now).0))
                    .collect();
                // Keyframe animations layer over transitions (CSS precedence).
                for (&id, anim) in &s.animations {
                    if let Some(node) = s.js_nodes.get(&id) {
                        if let Some(ov) = anim.overrides(&motion::Visual::of(&node.props), now) {
                            motion_overrides.entry(id).or_default().overlay(ov);
                        }
                    }
                }
                // Canvases easing toward new data draw an interpolated command
                // list instead of their own (the target); empty when none move.
                let canvas_anim: std::collections::HashMap<u32, Vec<CanvasCmd>> = s.canvas_tweens
                    .iter()
                    .filter_map(|(&id, t)| s.canvas_cmds.get(&id).map(|to| (id, t.sample(to, now).0)))
                    .collect();
                // For each redrawn canvas, the part of it that actually changed
                // since it was last drawn (so a moved crosshair doesn't repaint
                // the whole chart); a canvas not listed is damaged whole.
                let canvas_damage = canvas_damage::plan(s, &canvas_anim, &motion_overrides);

                // ── Damage computation (soft present + TinySkia only) ─────────
                // Redraw + push only the changed region.  Full frame when the
                // splash is up, a dev-overlay refresh is due (overlay draws on
                // top of arbitrary content), or the damage analysis bails.
                //
                // Caret blink: the caret isn't in dirty_nodes (it's render-side
                // state), so blink frames contribute the focused TextInput's
                // rect — captured during the previous render — to the damage
                // union.  An idle focused editor repaints one input at 2 Hz,
                // not the whole window.
                // Devtools: what the app's own changes redraw this frame, on
                // any renderer (paint flashing, frame detail). Only computed
                // while one of them is on.
                #[cfg(feature = "dev")]
                let (app_damage, dirty_list): (Option<[f64; 4]>, Option<(Vec<u32>, usize)>) =
                    if (s.paint_flash || s.frame_details.is_some()) && !s.dirty_nodes.is_empty() {
                        let full = [0.0, 0.0, s.gpu.width() as f64, s.gpu.height() as f64];
                        let rects = scene::compute_frame_damage(s, &motion_overrides, &canvas_damage);
                        let area = rects.as_deref().and_then(damage_rects::bounds)
                            .map(|(x, y, w, h)| [x, y, w, h]).unwrap_or(full);
                        if s.paint_flash {
                            let now = Instant::now();
                            match &rects {
                                Some(rs) => for r in rs { s.flashes.push(([r.0, r.1, r.2, r.3], now)); },
                                None => s.flashes.push((full, now)),
                            }
                        }
                        let list = s.frame_details.is_some().then(|| {
                            let mut ids: Vec<u32> = s.dirty_nodes.iter().copied().collect();
                            ids.sort_unstable();
                            let total = ids.len();
                            ids.truncate(200);
                            (ids, total)
                        });
                        (Some(area), list)
                    } else {
                        (None, None)
                    };

                // A frame that is only a scroll of one scroller is done by moving the last frame's rows and drawing just the exposed ones
                // (see `scroll_blit`); anything it is not sure about falls through to the usual damage below.
                let scroll_blit = if matches!(s.gpu, Present::Soft(_))
                    && matches!(s.renderer, glyx_renderer::AnyRenderer::TinySkia(_))
                    && !s.splash_state.as_ref().map_or(false, |sp| sp.is_visible())
                {
                    scroll_blit::detect(s, blink_changed)
                } else {
                    None
                };

                let frame_damage: Option<Vec<damage_rects::Rect>> = if let Some(b) = &scroll_blit {
                    Some(b.damage.clone())
                } else {
                    let soft = matches!(s.gpu, Present::Soft(_));
                    let splash_up = s.splash_state.as_ref().map_or(false, |sp| sp.is_visible());
                    #[cfg(feature = "dev")]
                    let overlay_up = !overlay_layer
                        && (s.dev_mode.as_ref()
                            .map_or(false, |d| d.overlay_visible || dev_mode::visible_error(d).is_some())
                            || s.devtools_highlight.is_some()
                            || !s.flashes.is_empty()
                            || s.overlay_was_drawn);
                    #[cfg(not(feature = "dev"))]
                    let overlay_up = false;

                    if !soft || splash_up || overlay_up {
                        None
                    } else {
                        // Dirty-node contribution: empty set → no rects;
                        // non-empty → the coalesced rects, or bail (full frame).
                        let dirty_damage: Option<Vec<damage_rects::Rect>> =
                            if s.dirty_nodes.is_empty() {
                                Some(Vec::new())
                            } else {
                                scene::compute_frame_damage(s, &motion_overrides, &canvas_damage)
                            };
                        match dirty_damage {
                            None => None, // bail → full
                            Some(mut rects) => {
                                if blink_changed {
                                    match s.cursor_node_rect {
                                        // Pad matches compute_frame_damage's AA slack.
                                        Some((cx, cy, cw, ch)) => {
                                            rects.push((cx - 4.0, cy - 4.0, cw + 8.0, ch + 8.0));
                                            Some(damage_rects::coalesce(rects))
                                        }
                                        // Caret position unknown (first blink
                                        // before any render) → full frame.
                                        None => None,
                                    }
                                } else if rects.is_empty() {
                                    None
                                } else {
                                    Some(rects)
                                }
                            }
                        }
                    }
                };

                #[cfg(feature = "dev")]
                if let Some(log) = s.damage_log.as_mut() {
                    // Bounded: a client that stops reading can't grow this.
                    if log.len() < 600 {
                        log.push(crate::state::DamageRecord {
                            rect: frame_damage.as_deref().and_then(damage_rects::bounds).map(|(x, y, w, h)| [x, y, w, h]),
                            dirty_nodes: s.dirty_nodes.len(),
                            timestamp_ms: std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis() as u64).unwrap_or(0),
                        });
                    }
                }

                // Render / present split for the perf record: render runs from
                // here (frame building) to the present call; present is the
                // hand-off to the OS minus any pacing sleep.
                let render_start = Instant::now();
                let mut present_ms = 0.0_f64;
                let mut pace_ms = 0.0_f64;

                {
                    static FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !FIRST.swap(true, std::sync::atomic::Ordering::Relaxed) { startup_mark("core: first frame: before drawing"); }
                }
                let physical_damage: Option<Vec<damage_rects::Rect>> = match (&frame_damage, s.ui_scale) {
                    // (A scroll blit names its rectangles in physical pixels already.)
                    (Some(rects), sc) if sc != 1.0 && scroll_blit.is_none() => Some(rects.iter().map(|&r| units::rect_to_physical_out(r, sc)).collect()),
                    _ => None,
                };
                let renderer_damage: Option<&[damage_rects::Rect]> = physical_damage.as_deref().or(frame_damage.as_deref());
                let mut frame = match (&s.renderer, renderer_damage) {
                    (glyx_renderer::AnyRenderer::TinySkia(_), Some(_)) => {
                        match &mut s.renderer {
                            glyx_renderer::AnyRenderer::TinySkia(r) => match (&scroll_blit, renderer_damage) {
                                (Some(b), Some(damage)) => glyx_renderer::AnyFrame::TinySkia(r.begin_frame_scrolled(damage, b.region, b.dy)),
                                _ => glyx_renderer::AnyFrame::TinySkia(r.begin_frame_damaged(renderer_damage)),
                            },
                            _ => unreachable!(),
                        }
                    }
                    _ => s.renderer.begin_frame(),
                };
                // Everything drawn from here on is in layout units; the frame scales it to the surface.
                frame.set_ui_scale(s.ui_scale as f64);
                let mut any_cursor_active = false;
                #[cfg(feature = "canvas3d")]
                let mut canvas3d_overlays: Vec<(u32, f32, f32, f32, f32)> = Vec::new();
                #[cfg(feature = "webview")]
                let mut webview_overlays: Vec<(u32, f32, f32, f32, f32)> = Vec::new();

                if let Some(root_id) = s.js_root {
                    s.frame_serial += 1;
                    let mut render_ctx = RenderCtx {
                        nodes:             &s.js_nodes,
                        overrides:         &motion_overrides,
                        images:            &s.images,
                        resolved_by_id:     &s.resolved_by_id,
                        z_order:            &s.z_order,
                        frame:             &mut frame,
                        text_sys:          &mut s.text_sys,
                        label_cache:       &mut s.label_cache,
                        clips:             Vec::new(),
                        canvas_cmds:       &s.canvas_cmds,
                        canvas_anim:       &canvas_anim,
                        canvas_pixels:     &mut s.canvas_pixels,
                        scroll_drawn:      &mut s.scroll_drawn,
                        frame_serial:      s.frame_serial,
                        #[cfg(feature = "canvas3d")]
                        canvas3d_overlays: &mut canvas3d_overlays,
                        #[cfg(feature = "webview")]
                        webview_overlays: &mut webview_overlays,
                        camera_streams:    &s.camera_streams,
                        video_streams:     &s.video_streams,
                        cursor_blink_on:   s.cursor_blink_on,
                        any_cursor_active: &mut any_cursor_active,
                        cursor_node_rect:  &mut s.cursor_node_rect,
                        dirty_subtrees:      &s.dirty_subtrees,
                        scene_cache:         &mut s.scene_cache,
                        scene_cache_new:     &mut s.scene_cache_new,
                        boundary_cache:      &mut s.boundary_scene_cache,
                        boundary_cache_new:  &mut s.boundary_scene_cache_new,
                        win_w: (s.gpu.width()  as f32 / s.ui_scale) as f64,
                        win_h: (s.gpu.height() as f32 / s.ui_scale) as f64,
                        ui_scale: s.ui_scale,
                    };
                    render_subtree(root_id, 0.0, 0.0, 1.0, &mut render_ctx);
                } else if !s.decorations {
                    // JS never produced a scene (crashed / failed to eval)
                    // and there's no OS titlebar to fall back on — the
                    // window would otherwise be fully blank and
                    // unclosable via any visible control. Same fixed
                    // top-right hit-box used by the MouseInput handler
                    // below and the Escape-key fallback.
                    let win_w = (s.gpu.width()  as f32 / s.ui_scale) as f64;
                    let win_h = (s.gpu.height() as f32 / s.ui_scale) as f64;
                    frame.fill_rect(0.0, 0.0, win_w, win_h, peniko::Color::from_rgba8(20, 20, 24, 255));
                    frame.fill_rect(win_w - CLOSE_BTN_SIZE, 0.0, CLOSE_BTN_SIZE, CLOSE_BTN_SIZE,
                        peniko::Color::from_rgba8(70, 30, 30, 255));
                    let x_lbl = s.text_sys.label("✕", 14.0);
                    frame.draw_text(&x_lbl, win_w - CLOSE_BTN_SIZE + 11.0, 9.0,
                        peniko::Color::from_rgba8(255, 190, 190, 255));
                }

                // Position the OS IME candidate window at the focused text
                // field's caret. Only meaningful while a node is focused —
                // `cursor_node_rect` is written by render.rs's Text case
                // whenever a focused, cursor-showing TextInput is drawn.
                if s.focused_node.is_some() {
                    if let Some((cx, cy, cw, ch)) = s.cursor_node_rect {
                        let sc = s.ui_scale as f64;
                        s.window.set_ime_cursor_area(
                            winit::dpi::PhysicalPosition::new(cx * sc, cy * sc),
                            winit::dpi::PhysicalSize::new((cw * sc).max(1.0), (ch * sc).max(1.0)),
                        );
                    }
                }

                // Push the accessibility tree — only when something actually
                // changed since the last push (`a11y_dirty`, set by
                // `apply_scene_commands`). `update_if_active` is cheap when no
                // AT is running, but rebuilding the whole tree from `js_nodes`
                // every frame is real work once one IS running, so this is
                // gated rather than unconditional.
                #[cfg(feature = "a11y")]
                if s.a11y_dirty {
                    if let Some(update) = a11y::build_tree(&mut *s) {
                        (s.a11y_update.0)(update);
                    }
                    s.a11y_dirty = false;
                }

                // Native webview children: create/reposition/hide to match this
                // frame's `webview_overlays`. A webview is a real OS child window
                // the OS composites itself — not Vello content — so this runs
                // unconditionally here rather than inside the Present::Gpu-only
                // 3D-overlay blit block below.
                #[cfg(feature = "webview")]
                if let Some(cap) = s.webview_cap.filter(|_| glyx_security::get().webview) {
                    use raw_window_handle::HasWindowHandle;
                    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
                    for (id, x, y, w, h) in &webview_overlays {
                        seen.insert(*id);
                        if let Some(&handle) = s.webview_instances.get(id) {
                            // Only call set_bounds on an actual change — calling it every
                            // frame with an unchanged rect made WebView2 behave as if
                            // continuously resizing and stop repainting until an input
                            // event (e.g. mouse hover) forced it to catch up.
                            let bounds_changed = s.webview_last_bounds.get(id) != Some(&(*x, *y, *w, *h));
                            if bounds_changed {
                                unsafe { (cap.set_bounds)(handle, *x, *y, *w, *h); }
                                s.webview_last_bounds.insert(*id, (*x, *y, *w, *h));
                            }
                            if s.webview_hidden.remove(id) {
                                unsafe { (cap.set_visible)(handle, 1); }
                            }
                            // Reconcile URL/HTML changes without recreating the instance.
                            if let Some(node) = s.js_nodes.get(id) {
                                let src = node.props.webview_html.as_deref()
                                    .or(node.props.webview_src.as_deref());
                                if let Some(src) = src {
                                    let changed = s.webview_last_src.get(id).map(|s| s.as_str()) != Some(src);
                                    if changed {
                                        unsafe { (cap.load_url)(handle, src.as_ptr(), src.len()); }
                                        s.webview_last_src.insert(*id, src.to_string());
                                    }
                                }
                            }
                        } else if let Some(node) = s.js_nodes.get(id) {
                            let (content, is_html) = match (&node.props.webview_html, &node.props.webview_src) {
                                (Some(html), _) => (html.as_str(), 1u8),
                                (None, Some(src)) => (src.as_str(), 0u8),
                                (None, None) => continue,
                            };
                            let opts = node.props.webview_opts.as_deref().unwrap_or("{}");
                            let Ok(raw) = s.window.window_handle() else { continue };
                            let parent_ptr = match raw.as_raw() {
                                #[cfg(target_os = "windows")]
                                raw_window_handle::RawWindowHandle::Win32(h) => {
                                    h.hwnd.get() as *mut std::ffi::c_void
                                }
                                #[cfg(target_os = "macos")]
                                raw_window_handle::RawWindowHandle::AppKit(h) => {
                                    h.ns_view.as_ptr()
                                }
                                #[cfg(all(unix, not(target_os = "macos")))]
                                raw_window_handle::RawWindowHandle::Xlib(h) => {
                                    h.window as *mut std::ffi::c_void
                                }
                                _ => continue,
                            };
                            let handle = unsafe {
                                (cap.create)(
                                    parent_ptr,
                                    content.as_ptr(), content.len(), is_html,
                                    *x, *y, *w, *h,
                                    opts.as_ptr(), opts.len(),
                                )
                            };
                            if handle != 0 {
                                s.webview_instances.insert(*id, handle);
                                s.webview_last_src.insert(*id, content.to_string());
                                s.webview_last_bounds.insert(*id, (*x, *y, *w, *h));
                            }
                        }
                    }
                    // Anything tracked but not seen this frame (display:none,
                    // scrolled out, node about to be removed next tick) — hide
                    // rather than destroy, so quick re-shows don't pay init cost.
                    for (&id, &handle) in s.webview_instances.iter() {
                        if !seen.contains(&id) && s.webview_hidden.insert(id) {
                            unsafe { (cap.set_visible)(handle, 0); }
                        }
                    }
                }

                // Splash screen overlay — drawn on top of JS scene.
                if let Some(sp) = &mut s.splash_state {
                    if sp.is_visible() {
                        let sw = (s.gpu.width()  as f32 / s.ui_scale) as f64;
                        let sh = (s.gpu.height() as f32 / s.ui_scale) as f64;
                        let bg = rgba_to_vello(sp.background);
                        let image_scale = sp.image_scale; // read before the &mut borrow below
                        frame.fill_rect(0.0, 0.0, sw, sh, bg);
                        if let Some(img) = sp.current_image() {
                            let iw = img.width  as f64;
                            let ih = img.height as f64;
                            // Two caps, take the smaller: (1) fit within the
                            // window at all, (2) never exceed `image_scale`
                            // of the smaller window dimension — this is what
                            // keeps a full-bleed source image (an app icon
                            // with no transparent margin, say) from filling
                            // the whole window and swallowing `background`.
                            let fit_scale = (sw / iw).min(sh / ih).min(1.0);
                            let max_dim   = sw.min(sh) * image_scale;
                            let cap_scale = (max_dim / iw).min(max_dim / ih);
                            let scale = fit_scale.min(cap_scale);
                            let dw = iw * scale;
                            let dh = ih * scale;
                            let dx = (sw - dw) * 0.5;
                            let dy = (sh - dh) * 0.5;
                            frame.draw_image(img, dx, dy, dw, dh);
                        }
                        // Request another frame so the splash keeps redrawing until hidden.
                        (s.request_redraw)();
                    }
                }

                // The other renderers draw the overlays into the app's own frame; the CPU renderer's are in a layer of their
                // own, rendered just before the frame is presented (`render_overlay_layer`).
                #[cfg(feature = "dev")]
                if !overlay_layer {
                    draw_dev_overlay(s, &mut frame);
                    draw_error_overlay(s, &mut frame);
                    dev_mode::draw_devtools_highlight(s, &mut frame);
                    s.overlay_was_drawn = s.devtools_highlight.is_some() || !s.flashes.is_empty();
                } else {
                    s.overlay_was_drawn = false;
                }

                // (overlay timer reschedule moved to before the blit-only fast path above)

                // ── Idle wgpu→soft downgrade ─────────────────────────────────
                // If this window was lazily upgraded for Canvas3D and no 3D
                // overlay has been composited for 60 s, release the entire
                // wgpu layer and return to software present.  The debounce
                // prevents device-creation thrash when 3D views mount and
                // unmount rapidly (e.g. tab switching).
                #[cfg(feature = "canvas3d")]
                {
                    const IDLE_3D: Duration = Duration::from_secs(60);
                    if !canvas3d_overlays.is_empty() {
                        s.canvas3d_last_used = Some(Instant::now());
                        s.downgrade_timer_armed = false;
                    } else if s.gpu_was_upgraded && matches!(s.gpu, Present::Gpu(_)) {
                        let last = s.canvas3d_last_used.unwrap_or(frame_start);
                        if last.elapsed() >= IDLE_3D {
                            match soft_present::SoftPresent::new(Arc::clone(&s.window)) {
                                Ok(sp) => {
                                    log::info!(
                                        "Canvas3D idle for 60 s — releasing wgpu, \
                                         back to software present."
                                    );
                                    let size = s.window.inner_size();
                                    s.renderer = AnyRenderer::TinySkia(
                                        glyx_renderer::TinySkiaRenderer::new_cpu_only(
                                            size.width, size.height));
                                    s.renderer.set_background_color(rgba_to_vello(window_bg));
                                    s.gpu = Present::Soft(sp);
                                    s.renderer_3d = None;
                                    s.gpu_was_upgraded = false;
                                    s.gpu_upgrade_failed = false;
                                    s.pipeline_cache_saved = false;
                                    // This frame targeted the old wgpu renderer;
                                    // discard and re-render through soft present.
                                    (s.request_redraw)();
                                    return;
                                }
                                Err(e) => {
                                    // Keep the wgpu path; don't retry every frame.
                                    log::warn!("idle downgrade unavailable: {e}");
                                    s.gpu_was_upgraded = false;
                                }
                            }
                        } else if !s.downgrade_timer_armed {
                            // Static 3D-less screens get no further frames, so
                            // arm one wake-up at the deadline to run this check.
                            s.downgrade_timer_armed = true;
                            let req = Arc::clone(&s.request_redraw);
                            let wait = IDLE_3D.saturating_sub(last.elapsed())
                                + Duration::from_millis(100);
                            tokio_handle.spawn(async move {
                                tokio::time::sleep(wait).await;
                                req();
                            });
                        }
                    }
                    // Direct2D-on-Canvas3D bridge downgrade (Phase 6): the
                    // bridge owns its own independent headless wgpu device
                    // (not Direct2D's own D3D11 device/swap chain, which is
                    // untouched throughout), so tearing it down after idle is
                    // just dropping that device — no swap-chain-recreation
                    // risk, unlike the shared-device design this replaced.
                    #[cfg(all(target_os = "windows", feature = "canvas3d"))]
                    if s.d2d_3d_bridge.is_some() {
                        let last = s.canvas3d_last_used.unwrap_or(frame_start);
                        if last.elapsed() >= IDLE_3D {
                            log::info!("Canvas3D idle for 60 s — releasing Direct2D 3D bridge device.");
                            s.d2d_3d_bridge = None;
                            s.d2d_3d_bridge_failed = false;
                        } else if !s.downgrade_timer_armed {
                            s.downgrade_timer_armed = true;
                            let req = Arc::clone(&s.request_redraw);
                            let wait = IDLE_3D.saturating_sub(last.elapsed())
                                + Duration::from_millis(100);
                            tokio_handle.spawn(async move {
                                tokio::time::sleep(wait).await;
                                req();
                            });
                        }
                    }
                }

                // ── Lazy soft→wgpu upgrade for Canvas3D ──────────────────────
                // 2D-only apps never create a wgpu device (35 MB baseline);
                // the first Canvas3D node pays the GPU cost on demand, once.
                #[cfg(feature = "canvas3d")]
                if !canvas3d_overlays.is_empty()
                    && matches!(s.gpu, Present::Soft(_))
                    && !s.gpu_upgrade_failed
                {
                    log::info!("Canvas3D node detected — initialising wgpu present path.");
                    match pollster::block_on(GpuContext::new(Arc::clone(&s.window))) {
                        Ok(gpu_ctx) => match AnyRenderer::new(&gpu_ctx, BackendKind::TinySkia) {
                            Ok(mut r) => {
                                r.set_background_color(rgba_to_vello(window_bg));
                                s.renderer = r;
                                s.gpu = Present::Gpu(gpu_ctx);
                                s.pipeline_cache_saved = false;
                                s.gpu_was_upgraded = true;
                                s.canvas3d_last_used = Some(Instant::now());
                                // This frame was rasterized for the soft path;
                                // discard it and re-render through wgpu.  The
                                // frame owns the old renderer's shared state,
                                // which dies with the replaced renderer.
                                (s.request_redraw)();
                                return;
                            }
                            Err(e) => {
                                s.gpu_upgrade_failed = true;
                                log::error!("Canvas3D wgpu upgrade failed (renderer): {e}");
                            }
                        },
                        Err(e) => {
                            s.gpu_upgrade_failed = true;
                            log::error!("Canvas3D wgpu upgrade failed (GPU): {e}");
                        }
                    }
                }

                // ── Lazy Direct2D-on-Canvas3D bridge creation (Phase 6) ───────
                // Direct2D's own D3D11 device/swap chain (s.gpu) is never
                // touched here — only an independent, headless wgpu device
                // owned by the bridge is created, so there's no
                // swap-chain-recreation risk. Crucially, this must NOT
                // discard-and-return like the wgpu/TinySkia upgrade blocks
                // above: `s.renderer.begin_frame()` (well before this point)
                // has already called Direct2D's `BeginDraw()` on the device
                // context for this frame, and `BeginDraw`/`EndDraw` must be
                // paired — an early return here would skip `EndDraw`,
                // leaving the context in a bad state that fails the NEXT
                // frame's `EndDraw` instead. Since creating the bridge
                // doesn't touch `s.gpu`/`s.renderer` at all, this frame's
                // already-drawn 2D content stays perfectly valid; just create
                // the bridge and fall through so the render arm below picks
                // it up immediately (no frame needs to be thrown away).
                #[cfg(all(target_os = "windows", feature = "canvas3d"))]
                if !canvas3d_overlays.is_empty()
                    && matches!(s.gpu, Present::Direct2D(_))
                    && s.d2d_3d_bridge.is_none()
                    && !s.d2d_3d_bridge_failed
                {
                    let (w, h) = match &s.gpu {
                        Present::Direct2D(dp) => (dp.width(), dp.height()),
                        _ => unreachable!(),
                    };
                    log::info!("Canvas3D node detected — creating Direct2D 3D bridge device.");
                    match glyx_renderer::Direct2DGpuBridge::new(w, h) {
                        Ok(bridge) => {
                            s.d2d_3d_bridge = Some(bridge);
                        }
                        Err(e) => {
                            s.d2d_3d_bridge_failed = true;
                            log::error!("Direct2D 3D bridge creation failed: {e}");
                        }
                    }
                }
                #[cfg(feature = "canvas3d")]
                if !canvas3d_overlays.is_empty() {
                    s.canvas3d_last_used = Some(Instant::now());
                }

                {
                    static FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !FIRST.swap(true, std::sync::atomic::Ordering::Relaxed) { startup_mark("core: first frame: drawn, presenting"); }
                }
                let gpu_start = Instant::now();
                #[cfg(feature = "dev")]
                if overlay_layer { dev_mode::render_overlay_layer(s); }
                #[cfg(feature = "dev")]
                let overlay = dev_mode::overlay_pixels(&s.overlay_renderer, s.overlay_bbox);
                #[cfg(not(feature = "dev"))]
                let overlay: Option<soft_present::OverlayPixels> = None;
                match &mut s.gpu {
                    Present::Gpu(gpu) => {
                        let texture = texture.expect("wgpu path always acquires a texture");
                        if let Err(e) = s.renderer.render_frame(gpu, &texture, frame) {
                            log::error!("Render error: {}", e);
                            // The next frame replaces the renderer (see `fall_back_to_cpu`).
                            if gpu.is_hung() {
                                s.frame_owed = true;
                                (s.request_redraw)();
                            }
                            return;
                        }
                        // Vello draws frames that may outgrow its scratch buffers
                        // without waiting for the GPU; it asks for the counters to
                        // be read next frame instead. Schedule that wake: the frame
                        // gate above reads them and renders again only if the
                        // frame did not fit.
                        s.adaptive_follow_up = s.renderer.needs_follow_up_frame();
                        if s.adaptive_follow_up {
                            (s.request_redraw)();
                        }

                        // 3D overlays — blitted on top of Vello with LoadOp::Load.
                        #[cfg(feature = "canvas3d")]
                        if !canvas3d_overlays.is_empty() {
                            let surface_view = texture.texture.create_view(&Default::default());
                            let sw = gpu.width()  as f32;
                            let sh = gpu.height() as f32;
                            for (id, x, y, w, h) in &canvas3d_overlays {
                                // Lazy-initialise Renderer3D on first use.
                                if s.renderer_3d.is_none() {
                                    s.renderer_3d = Some(glyx_3d::Renderer3D::new(
                                        &gpu.device,
                                        &gpu.queue,
                                        gpu.surface_format(),
                                    ));
                                }
                                if s.canvas3d_dirty.contains(id) {
                                    // Scene changed this frame: full re-render.
                                    if let Some(scene) = s.canvas3d_scenes.get(id) {
                                        let gltf_paths: Vec<&str> = scene.meshes.iter()
                                            .filter_map(|m| match &m.geometry {
                                                glyx_3d::Geometry3D::Gltf { path, .. } => Some(path.as_str()),
                                                _ => None,
                                            })
                                            .collect();
                                        let r3d = s.renderer_3d.as_mut().unwrap();
                                        for path in gltf_paths {
                                            if let Err(e) = r3d.load_gltf(&gpu.device, &gpu.queue, path) {
                                                log::warn!("GLTF load error '{}': {}", path, e);
                                            }
                                        }
                                        r3d.render(&gpu.device, &gpu.queue,
                                                   *id, scene, *x, *y, *w, *h,
                                                   &surface_view, sw, sh);
                                    }
                                    s.canvas3d_dirty.remove(id);
                                } else if s.canvas3d_scenes.contains_key(id) {
                                    // Scene unchanged: blit cached texture, skip the 3D pipeline.
                                    let r3d = s.renderer_3d.as_mut().unwrap();
                                    r3d.blit_only(&gpu.device, &gpu.queue,
                                                  *id, *x, *y, *w, *h,
                                                  &surface_view, sw, sh);
                                }
                            }
                        }

                        // Drain pending __glyx_canvas3d_raycast requests — needs the
                        // live Renderer3D + Scene3D, which only glyx-core has, so
                        // this can't be answered synchronously from the binding
                        // call site. Answered as JSON, polled by JS each frame via
                        // __glyx_canvas3d_raycast_poll (same shape as video/webview
                        // events) rather than resolving a promise directly, since
                        // promise-resolution machinery is kept engine-internal.
                        #[cfg(feature = "canvas3d")]
                        {
                            let pending: Vec<_> = s.runtime.raycast_requests().lock().drain(..).collect();
                            if !pending.is_empty() {
                                let mut out = Vec::with_capacity(pending.len());
                                for req in pending {
                                    let hit = s.renderer_3d.as_ref()
                                        .zip(s.canvas3d_scenes.get(&req.canvas_id))
                                        .and_then(|(r3d, scene)| r3d.raycast(req.canvas_id, scene, req.ndc_x, req.ndc_y));
                                    out.push(match hit {
                                        Some(h) => format!(
                                            r#"{{"reqId":{},"meshIndex":{},"point":[{},{},{}],"distance":{}}}"#,
                                            req.req_id, h.mesh_index, h.point[0], h.point[1], h.point[2], h.distance,
                                        ),
                                        None => format!(r#"{{"reqId":{},"hit":null}}"#, req.req_id),
                                    });
                                }
                                s.runtime.raycast_results().lock().extend(out);
                            }
                        }

                        #[cfg(feature = "dev")]
                        capture_gpu_screenshot(&mut s.gpu_screenshot, gpu, &texture);
                        let t = Instant::now();
                        texture.present();
                        present_ms = t.elapsed().as_secs_f64() * 1000.0;
                    }
                    Present::Soft(sp) => {
                        // CPU path: finalize the tiny-skia frame and blit it to
                        // the window via the OS software surface.  No wgpu.
                        #[cfg(feature = "canvas3d")]
                        if !canvas3d_overlays.is_empty() {
                            // Only reachable when the automatic wgpu upgrade
                            // above failed (gpu_upgrade_failed set, logged once).
                            log::debug!("Canvas3D overlays skipped: wgpu unavailable.");
                        }
                        match (&mut s.renderer, frame) {
                            (glyx_renderer::AnyRenderer::TinySkia(r),
                             glyx_renderer::AnyFrame::TinySkia(f)) => {
                                r.finish_frame_soft(f, |rgba, w, h, damage| {
                                    let t = Instant::now();
                                    sp.present_rgba(rgba, w, h, damage, overlay);
                                    pace_ms = sp.last_pace_ms();
                                    present_ms = (t.elapsed().as_secs_f64() * 1000.0 - pace_ms).max(0.0);
                                });
                            }
                            _ => {
                                log::error!("soft present requires the TinySkia renderer");
                                return;
                            }
                        }
                    }
                    #[cfg(target_os = "windows")]
                    Present::Direct2D(dp) => {
                        // D2D draws directly into its own device context during
                        // frame-build (no CPU pixel buffer, no wgpu texture) —
                        // finish_frame_d2d is EndDraw() + reclaiming the font
                        // cache moved into the frame at begin_frame; presenting
                        // the swap chain is D2DPresent's own job, called right after.
                        match (&mut s.renderer, frame) {
                            #[cfg_attr(not(feature = "canvas3d"), allow(unused_mut))]
                            (glyx_renderer::AnyRenderer::Direct2D(r),
                             glyx_renderer::AnyFrame::Direct2D(mut f)) => {
                                // Canvas3D bridge overlay (Phase 6) — must draw
                                // into `f` BEFORE finish_frame_d2d's EndDraw()
                                // below, same "more draw calls before present"
                                // window the Present::Gpu arm above uses for its
                                // own 3D overlay blit.
                                #[cfg(feature = "canvas3d")]
                                if !canvas3d_overlays.is_empty() {
                                    if let Some(bridge) = s.d2d_3d_bridge.as_mut() {
                                        let (w, h) = (dp.width(), dp.height());
                                        if let Some(bytes) = bridge.render_overlays(
                                            &canvas3d_overlays, &s.canvas3d_scenes, w, h,
                                        ) {
                                            f.draw_raw_rgba_overlay(&bytes, w, h);
                                        }
                                    } else if !s.d2d_3d_bridge_failed {
                                        // Bridge creation is still pending this frame
                                        // (see the lazy-init block above) — nothing
                                        // to draw yet, next frame will have it.
                                    } else {
                                        log::debug!("Canvas3D overlays skipped: Direct2D 3D bridge unavailable.");
                                    }
                                }
                                if let Err(e) = r.finish_frame_d2d(f) {
                                    log::error!("Direct2D render error: {e}");
                                    return;
                                }
                                let t = Instant::now();
                                dp.present();
                                present_ms = t.elapsed().as_secs_f64() * 1000.0;
                            }
                            _ => {
                                log::error!("Direct2D present requires the Direct2D renderer");
                                return;
                            }
                        }
                    }
                }

                let render_ms = (render_start.elapsed().as_secs_f64() * 1000.0 - present_ms - pace_ms).max(0.0);
                let (win_w, win_h) = (s.gpu.width() as u64, s.gpu.height() as u64);
                let damage_px = frame_damage.as_deref().map_or(win_w * win_h, |r| damage_rects::total_area(r) as u64);
                let animating = (s.transitions.len() + s.canvas_tweens.len() + s.animations.values().filter(|a| !a.settled).count()) as u32;

                // Pre-init splash handoff: the main window's first real frame
                // has now actually rendered and presented (we just did it,
                // above). The main window has been visible the whole time —
                // `AlwaysOnTop` on the splash window is what's actually kept
                // its blank content off-screen (see glyx-shell's `resumed()`)
                // — so all that's left is closing the splash, which reveals
                // the main window's already-rendered frame underneath
                // instantly. `set_visible(true)` here is just a defensive
                // no-op should that ever change. One-shot: `pending_splash`
                // is `None` on every later frame, so this has no cost after
                // the first successful frame.
                if window_handle == 0 {
                    if let Some((splash_window, _splash_present)) = pending_splash.take() {
                        s.window.set_visible(true);
                        drop(splash_window);
                    }
                }

                // Release staging buffers and D3D12 command allocators from
                // completed GPU submissions.  Without this, wgpu's upload ring
                // buffer accumulates every frame (especially on DX12/iGPU where
                // GPU memory = system RAM), causing unbounded RSS growth.
                s.gpu.poll();

                // Periodic V8 major GC — every ~5 s at 60 fps.
                // Animation loops (Canvas3D at 30 fps, Canvas2D at 60 fps) promote
                // short-lived React objects into V8's old generation faster than
                // automatic minor GC can drain them, causing ~46 KB/s RSS growth.
                // `gc_hint()` forces a full collection that reclaims them (<2 ms).
                s.gc_frame_counter = s.gc_frame_counter.wrapping_add(1);
                if s.gc_frame_counter % 180 == 0 {
                    s.runtime.gc_hint();
                    // After V8 reclaims its heap, force mimalloc to immediately
                    // decommit any segments that are now completely free rather
                    // than waiting for its background purge timer (which can
                    // take 20+ minutes to trigger a large segment decommit).
                    // mi_collect(force=true) is a no-op if nothing is free,
                    // so it is safe to call unconditionally here.
                    extern "C" { fn mi_collect(force: bool); }
                    unsafe { mi_collect(true); }
                }

                // Persist compiled shader bytecode once so subsequent launches
                // skip Vulkan shader recompilation.  Runs exactly once per
                // process (no-op after the first frame; no-op on DX12/Metal).
                if !s.pipeline_cache_saved {
                    s.renderer.try_save_pipeline_cache();
                    s.pipeline_cache_saved = true;
                }

                // Update prev_resolved/prev_visual snapshots and clear per-frame dirty sets.
                scene::record_visual_bounds(s, &motion_overrides);
                snapshot_resolved(s);
                s.label_cache.end_frame();
                s.dirty_nodes.clear();
                s.layout_only_dirty.clear();
                s.dirty_subtrees.clear();

                // Rotate scene cache: scene_cache_new becomes the cache for the
                // next frame; the old scene_cache (stale entries for hidden /
                // removed nodes) is cleared and reused as the write buffer.
                std::mem::swap(&mut s.scene_cache, &mut s.scene_cache_new);
                s.scene_cache_new.clear();
                // Same rotation for RepaintBoundary fragment cache.
                std::mem::swap(&mut s.boundary_scene_cache, &mut s.boundary_scene_cache_new);
                s.boundary_scene_cache_new.clear();

                let gpu_time_ms = gpu_start.elapsed().as_secs_f64() * 1000.0;
                {
                    static FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !FIRST.swap(true, std::sync::atomic::Ordering::Relaxed) { startup_mark("core: first frame rendered and presented"); }
                }

                // Record perf sample (skips the first frame where frame_time_ms = 0).
                let (frame_time_ms, js_time_ms, layout_time_ms) = perf_snapshot_pre;
                if frame_time_ms > 0.0 {
                    let heap = s.runtime.heap_stats();
                    // RSS is updated by a background tokio task every 2 s — zero OS cost here.
                    let process_rss = s.rss_bytes.load(std::sync::atomic::Ordering::Relaxed);
                    // wgpu GPU memory counters — reads atomics, zero GPU cost.
                    let (gpu_buf_bytes, gpu_tex_bytes, gpu_reserved_bytes,
                         gpu_buf_count, gpu_tex_count) = s.gpu.memory_counters();
                    let mut perf = s.perf.lock();
                    perf.last_frame_at = Some(frame_start);

                    // Dev mode: simple node-count leak heuristic.
                    // If the node count grows monotonically for 600 frames (5s at 120fps),
                    // emit a warning suggesting a possible render leak.
                    #[cfg(feature = "dev")]
                    {
                        if perf._node_history.len() >= 600 { perf._node_history.pop_front(); }
                        let prev = perf._node_history.back().copied().unwrap_or(0);
                        perf._node_history.push_back(perf_node_count);
                        if perf_node_count > prev {
                            perf._monotonic_frames += 1;
                            if perf._monotonic_frames == 600 {
                                perf.push_leak_warning(format!(
                                    "{{\"type\":\"nodeCount\",\"count\":{},\"frames\":600,\"msg\":\"Node count has grown monotonically for 600 frames — possible render leak\"}}",
                                    perf_node_count
                                ));
                            }
                        } else {
                            perf._monotonic_frames = 0;
                        }
                    }

                    // Capture startup baseline on first frame with valid RSS.
                    #[cfg(feature = "dev")]
                    if let Some(dev) = s.dev_mode.as_mut() {
                        if dev.startup_rss_bytes == 0 && process_rss > 0 {
                            dev.startup_rss_bytes      = process_rss;
                            dev.startup_v8_total_bytes = heap.total_heap_size;
                        }
                    }

                    perf.push(glyx_perf::PerfFrame {
                        frame_time_ms,
                        work_ms: (frame_start.elapsed().as_secs_f64() * 1000.0 - pace_ms).max(0.001),
                        js_time_ms,
                        layout_time_ms,
                        gpu_time_ms,
                        node_count: perf_node_count,
                        heap_used_bytes:  heap.used_heap_size,
                        heap_total_bytes: heap.total_heap_size,
                        process_rss_bytes: process_rss,
                        gpu_buffer_bytes:   gpu_buf_bytes,
                        gpu_texture_bytes:  gpu_tex_bytes,
                        gpu_reserved_bytes: gpu_reserved_bytes,
                        gpu_buffer_count:   gpu_buf_count,
                        gpu_texture_count:  gpu_tex_count,
                        render_ms,
                        present_ms,
                        damage_px,
                        partial: frame_damage.is_some(),
                        animating,
                    });
                    #[cfg(feature = "dev")]
                    if let Some(details) = s.frame_details.as_mut() {
                        if let Some((dirty, dirty_total)) = dirty_list {
                            if details.len() == 300 { details.pop_front(); }
                            details.push_back(crate::state::FrameDetail { seq: perf.frame_seq, dirty, dirty_total, damage: app_damage });
                        }
                    }
                    #[cfg(feature = "dev")]
                    if let Some(notify) = &s.devtools_notify { notify(); }
                } else {
                    s.perf.lock().last_frame_at = Some(frame_start);
                }

                s.cursor_was_active = any_cursor_active;
                if any_cursor_active {
                    // One persistent timer thread per window (lazy). Each frame we
                    // send the next blink deadline; the thread coalesces deadlines
                    // received while waiting and fires a single redraw per blink.
                    let tx = s.cursor_blink_tx.get_or_insert_with(|| {
                        let (tx, rx) = std::sync::mpsc::channel::<Instant>();
                        let redraw = Arc::clone(&s.request_redraw);
                        std::thread::Builder::new()
                            .name("glyx-cursor-blink".into())
                            .stack_size(64 * 1024)
                            .spawn(move || {
                                while let Ok(mut deadline) = rx.recv() {
                                    loop {
                                        let now = Instant::now();
                                        if deadline <= now { break; }
                                        match rx.recv_timeout(deadline - now) {
                                            Ok(newer) => deadline = newer,
                                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                                        }
                                    }
                                    redraw();
                                }
                            })
                            .expect("spawn cursor-blink timer");
                        tx
                    });
                    let _ = tx.send(s.cursor_blink_deadline);
                }
            }

            // ── Close ─────────────────────────────────────────────────────
            // ── Window occluded (minimised / hidden) ──────────────────────
            // Release the ~100–170 MB Vello GPU buffer pool while the window
            // is not visible.  Buffers are reallocated lazily on first redraw
            // after restore (µs cost; compiled shaders stay cached in driver).
            ShellEvent::Occluded { window_handle, occluded: true } => {
                if let Some(s) = windows.get_mut(&window_handle) {
                    s.renderer.trim_resources();
                    // Also drop CPU-side decoded image pixels. They'll be re-decoded
                    // from disk on restore (fast; atlas re-upload is the slow part,
                    // and that cost is paid anyway after trim_resources clears GPU buffers).
                    s.images_by_path.clear();
                    s.canvas_pixels.clear();
                    log::debug!("Window {window_handle} occluded — GPU buffer pool + image CPU cache released.");
                }
            }

            ShellEvent::Occluded { window_handle, .. } => {
                // Visible again. Buffers reallocate lazily; a frame that could not be shown while it was hidden is drawn now.
                if let Some(s) = windows.get(&window_handle) {
                    if s.frame_owed { (s.request_redraw)(); }
                }
            }

            ShellEvent::FocusChanged { focused: false, .. } => {
                // Window lost focus — user switched to another app.
                // Run V8 GC + renderer pool trim + mimalloc segment decommit
                // immediately while no frame is in flight. This is the primary
                // intelligent trigger for memory recovery; no developer action
                // required. The renderer pools (Vello GPU buffers, skia
                // glyph caches) rebuild lazily over the next few frames on return.
                for s in windows.values_mut() {
                    s.runtime.gc_hint();
                    s.renderer.trim_resources();
                    s.canvas_pixels.clear();
                    shrink_oversized_collections(s);
                }
                extern "C" { fn mi_collect(force: bool); }
                unsafe { mi_collect(true); }
                log::debug!("Focus lost — GC + renderer trim + mi_collect triggered.");
            }

            ShellEvent::FocusChanged { .. } => {} // gained focus: nothing to do

            ShellEvent::CloseRequested { window_handle } => {
                log::info!("Window {} closed.", window_handle);
                // Close SQLite pools gracefully before dropping the window state.
                if let Some(s) = windows.get(&window_handle) {
                    s.runtime.shutdown_db_pools();
                }
                // File streams the window opened and left open: release the files (a writer still writes what it had queued).
                glyx_runtime::close_window_streams(window_handle);
                // Free the dedupe slot so the window can be reopened.
                glyx_runtime::window_registry_remove(window_handle);
                windows.remove(&window_handle);
            }
        }
    });

    drop(tokio_rt);
    restart
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyx_gpu::GpuTier;
    use glyx_security::Capabilities;

    /// What one cached label costs in memory, measured as the growth of the process's private working set
    /// while holding many shaped labels (the allocator keeps freed pages, so only growth is meaningful).
    /// Sets the byte budget of the automatic label-cache size. Run by hand:
    ///   cargo test -p glyx-core --release -- --ignored --nocapture bench_label_memory
    #[test]
    #[ignore]
    #[cfg(feature = "dev")]
    fn bench_label_memory() {
        let mut ts = TextSystem::new();
        // Warm the font system and the allocator so the first label's one-off costs are not counted.
        let mut warm = Vec::new();
        for i in 0..2000 { warm.push(CachedLabel::new(&mut ts, &format!("warm {i}"), 13.0, f32::MAX, [0; 4], false, false, None)); }
        drop(warm);
        for (name, make) in [
            ("short (about 13 chars)", (|i: usize| format!("user{i}@x.com")) as fn(usize) -> String),
            ("medium (about 45 chars)", |i: usize| format!("The quick brown fox {i} jumps over the lazy dog")),
        ] {
            let n = 20_000;
            let before = crate::devtools::private_working_set().unwrap_or(0);
            let mut held = Vec::with_capacity(n);
            for i in 0..n { held.push(CachedLabel::new(&mut ts, &make(i), 13.0, f32::MAX, [0; 4], false, false, None)); }
            let after = crate::devtools::private_working_set().unwrap_or(0);
            println!("label memory, {name}: {:.0} bytes per label ({n} labels held, {} KB growth)", (after.saturating_sub(before)) as f64 / n as f64, after.saturating_sub(before) / 1024);
            drop(held);
        }
    }

    // ── Backend selection (renderMode + GPU tier → concrete backend) ──────────

    #[test]
    fn auto_selects_tinyskia_for_no_gpu_and_integrated() {
        // Integrated GPUs share system RAM, so GPU buffer pools inflate RSS —
        // the heuristic must route both tiers to the CPU rasterizer.
        assert_eq!(resolve_backend(RenderMode::Auto, GpuTier::None, false), BackendKind::TinySkia);
        assert_eq!(resolve_backend(RenderMode::Auto, GpuTier::Integrated, false), BackendKind::TinySkia);
    }

    #[test]
    fn auto_selects_vello_for_intel_arc() {
        assert_eq!(resolve_backend(RenderMode::Auto, GpuTier::DiscreteIntel, false), auto_for_discrete(INTEL_MAC));
    }

    #[test]
    fn auto_selects_vello_gpu_for_discrete() {
        assert_eq!(
            resolve_backend(RenderMode::Auto, GpuTier::Discrete, false),
            auto_for_discrete(INTEL_MAC),
        );
    }

    #[test]
    fn auto_avoids_vello_on_an_intel_mac() {
        assert_eq!(auto_for_discrete(true), BackendKind::TinySkia);
        assert_eq!(auto_for_discrete(false), BackendKind::Vello { use_cpu: false });
        // Asking for the GPU still gets it.
        assert_eq!(resolve_backend(RenderMode::Gpu, GpuTier::Discrete, false), BackendKind::Vello { use_cpu: false });
    }

    #[test]
    fn explicit_pin_beats_auto_detection() {
        // Even on a discrete GPU, an explicit backend pin must win.
        assert_eq!(resolve_backend(RenderMode::TinySkia, GpuTier::Discrete, false), BackendKind::TinySkia);
        assert_eq!(
            resolve_backend(RenderMode::Cpu, GpuTier::Discrete, false),
            BackendKind::Vello { use_cpu: true },
        );
    }

    #[test]
    fn force_cpu_downgrades_auto_and_gpu_but_not_pins() {
        // GLYX_CPU_RENDER=1: Auto behaves as if there were no GPU...
        assert_eq!(resolve_backend(RenderMode::Auto, GpuTier::Discrete, true), BackendKind::TinySkia);
        // ...an explicit Gpu pin falls back to Vello's CPU path...
        assert_eq!(
            resolve_backend(RenderMode::Gpu, GpuTier::Discrete, true),
            BackendKind::Vello { use_cpu: true },
        );
        // ...and explicit CPU-safe pins are unaffected.
        assert_eq!(resolve_backend(RenderMode::TinySkia, GpuTier::None, true), BackendKind::TinySkia);
    }

    #[test]
    fn auto_never_selects_direct2d() {
        // Direct2D is experimental/opt-in — Auto must only ever choose between
        // Vello and TinySkia, regardless of tier, even on Windows.
        for tier in [GpuTier::None, GpuTier::Integrated, GpuTier::DiscreteIntel, GpuTier::Discrete] {
            let backend = resolve_backend(RenderMode::Auto, tier, false);
            assert_ne!(backend, BackendKind::Direct2D);
        }
    }

    #[test]
    fn explicit_direct2d_pin_resolves_per_platform() {
        let backend = resolve_backend(RenderMode::Direct2D, GpuTier::Integrated, false);
        #[cfg(target_os = "windows")]
        assert_eq!(backend, BackendKind::Direct2D);
        // Non-Windows: falls back to TinySkia (with a logged warning) rather
        // than erroring, since Direct2D isn't a real option on that platform.
        #[cfg(not(target_os = "windows"))]
        assert_eq!(backend, BackendKind::TinySkia);
    }

    // ── renderMode string parsing ──────────────────────────────────────────────

    #[test]
    fn render_mode_strings_map_to_variants() {
        assert_eq!(parse_render_mode("auto"), RenderMode::Auto);
        assert_eq!(parse_render_mode("skia"), RenderMode::TinySkia);
        assert_eq!(parse_render_mode("cpu"), RenderMode::Cpu);
        assert_eq!(parse_render_mode("gpu"), RenderMode::Gpu);
        assert_eq!(parse_render_mode("direct2d"), RenderMode::Direct2D);
        // Unknown values fall back to Gpu rather than erroring.
        assert_eq!(parse_render_mode("not-a-mode"), RenderMode::Gpu);
    }

    // ── glyx.config.json → WindowConfig ───────────────────────────────────────

    fn apply(json: &str) -> (WindowConfig, Capabilities) {
        let mut cfg = WindowConfig::default();
        let (caps, _plugins) = apply_config_json(json, &mut cfg);
        (cfg, caps)
    }

    #[test]
    fn window_units_default_to_physical_pixels_and_logical_is_opt_in() {
        let (cfg, _) = apply(r#"{ "window": { "width": 900, "height": 600 } }"#);
        assert!(!cfg.logical_units);
        assert_eq!(cfg.scale_override, None);
        let (cfg, _) = apply(r#"{ "window": { "width": 900, "height": 600, "units": "logical" } }"#);
        assert!(cfg.logical_units);
        // Without GLYX_SCALE_FACTOR the display decides; the window is asked for in logical pixels.
        assert!(matches!(cfg.window_size(900, 600), winit::dpi::Size::Logical(_)) || cfg.scale_override.is_some());
        let (cfg, _) = apply(r#"{ "window": { "units": "pixels" } }"#);
        assert!(!cfg.logical_units, "an unknown unit falls back to physical");
        assert!(matches!(cfg.window_size(900, 600), winit::dpi::Size::Physical(_)));
    }

    #[test]
    fn config_window_overrides_apply() {
        let (cfg, _) = apply(r#"{
            "window": {
                "title": "My App", "width": 900, "height": 600,
                "renderMode": "skia", "decorations": false
            }
        }"#);
        assert_eq!(cfg.title, "My App");
        assert_eq!(cfg.width, 900);
        assert_eq!(cfg.height, 600);
        assert_eq!(cfg.render_mode, RenderMode::TinySkia);
        assert!(!cfg.decorations);
    }

    #[test]
    fn config_no_size_implies_maximized() {
        let (cfg, _) = apply(r#"{ "window": { "title": "x" } }"#);
        assert_eq!(cfg.startup_mode, glyx_shell::StartupMode::Maximized);

        let (cfg, _) = apply(r#"{ "window": { "width": 800, "height": 500 } }"#);
        assert_eq!(cfg.startup_mode, glyx_shell::StartupMode::Windowed);

        let (cfg, _) = apply(r#"{ "window": { "startupMode": "fullscreen" } }"#);
        assert_eq!(cfg.startup_mode, glyx_shell::StartupMode::Fullscreen);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_pipe_names_use_the_pipe_namespace() {
        assert_eq!(windows_pipe_name("notes-app"), r"\\.\pipe\glyx-notes-app");
    }

    #[test]
    fn the_settings_block_decides_what_javascript_may_change() {
        use glyx_settings::{Caller, SetError, Settings, Value};
        let on = |json: &str| {
            let settings = Settings::new(glyx_settings::defs::DEFS, &|_| None);
            if let Some(block) = serde_json::from_str::<config::GlyxConfigFile>(json).unwrap().settings {
                config::apply_settings_config(&block, &settings);
            }
            settings
        };
        let reduce = || Value::Str("on".into());
        // No block, or one that does not allow it: JavaScript is locked out.
        for json in ["{}", r#"{ "settings": {} }"#, r#"{ "settings": { "allowJsChanges": false } }"#] {
            assert_eq!(on(json).set("motion.reduce", reduce(), Caller::App), Err(SetError::AppLocked), "{json}");
        }
        // Allowed: the one setting marked for apps changes; a developer setting still does not.
        let s = on(r#"{ "settings": { "allowJsChanges": true } }"#);
        assert!(s.set("motion.reduce", reduce(), Caller::App).is_ok());
        assert_eq!(s.set("render.labelCache", Value::Int(4096), Caller::App), Err(SetError::NotAllowed));
        // A lock beats the allowance and holds against DevTools too; an unknown name is ignored.
        let s = on(r#"{ "settings": { "allowJsChanges": true, "lock": ["motion.reduce", "no.such.setting"] } }"#);
        assert_eq!(s.set("motion.reduce", reduce(), Caller::App), Err(SetError::Locked));
        assert_eq!(s.set("motion.reduce", reduce(), Caller::DevTools), Err(SetError::Locked));
        assert!(s.set("render.labelCache", Value::Int(4096), Caller::DevTools).is_ok());
    }

    #[test]
    fn config_max_fps_is_optional_and_clamped() {
        let (cfg, _) = apply(r#"{ "window": { "maxFps": 60 } }"#);
        assert_eq!(cfg.max_fps, Some(60));
        let (cfg, _) = apply(r#"{ "window": { "maxFps": 1 } }"#);
        assert_eq!(cfg.max_fps, Some(15));
        let (cfg, _) = apply(r#"{ "window": {} }"#);
        assert_eq!(cfg.max_fps, None);
    }

    #[test]
    #[cfg(feature = "v8")]
    fn dev_heap_cap_leaves_room_for_a_hot_reload_to_double_the_live_heap() {
        use crate::config::calc_heap_mb;
        const MB: usize = 1024 * 1024;
        // A small bundle: both get the 128 MB floor.
        assert_eq!(calc_heap_mb(MB, false), 128);
        assert_eq!(calc_heap_mb(MB, true), 128);
        // The 3.24 MB big-table bundle that overflowed at 38 MB on reload.
        assert_eq!(calc_heap_mb(3 * MB + MB / 4, false), 128);
        assert_eq!(calc_heap_mb(3 * MB + MB / 4, true), 128);
        assert_eq!(calc_heap_mb(16 * MB, false), 192);
        // Large bundles scale, and nothing passes the 512 MB ceiling.
        assert_eq!(calc_heap_mb(20 * MB, true), 512);
    }

    #[test]
    fn config_heap_cap_is_clamped() {
        let (cfg, _) = apply(r#"{ "window": { "maxJsHeapMb": 4 } }"#);
        assert_eq!(cfg.max_js_heap_mb, Some(16));
        let (cfg, _) = apply(r#"{ "window": { "maxJsHeapMb": 9999 } }"#);
        assert_eq!(cfg.max_js_heap_mb, Some(512));
        let (cfg, _) = apply(r#"{ "window": {} }"#);
        assert_eq!(cfg.max_js_heap_mb, None);
    }

    #[test]
    fn config_canvas_transport_defaults_and_clamps() {
        // Unknown protocol → binary (the default).
        let (cfg, _) = apply(r#"{ "canvas": { "protocol": "carrier-pigeon" } }"#);
        assert_eq!(cfg.canvas_protocol, "binary");
        let (cfg, _) = apply(r#"{ "canvas": { "protocol": "json" } }"#);
        assert_eq!(cfg.canvas_protocol, "json");
        // bufferKB clamped to [16, 4096].
        let (cfg, _) = apply(r#"{ "canvas": { "bufferKB": 1 } }"#);
        assert_eq!(cfg.canvas_buffer_kb, Some(16));
        let (cfg, _) = apply(r#"{ "canvas": { "bufferKB": 100000 } }"#);
        assert_eq!(cfg.canvas_buffer_kb, Some(4096));
    }

    #[test]
    fn config_capabilities_pass_through() {
        let (_, caps) = apply(r#"{
            "capabilities": {
                "db": true,
                "network": { "allow": ["api.example.com"] }
            }
        }"#);
        assert!(caps.db);
        assert!(caps.can_network("api.example.com"));
        assert!(!caps.can_network("other.example.com"));
    }

    #[test]
    fn config_webview_capability_defaults_false_and_parses_true() {
        // webview used to be entirely unenforced (no field on Capabilities at
        // all) — declaring it a real, parsed capability so a <WebView> node
        // fails closed without it, matching every other capability.
        let (_, caps_off) = apply(r#"{ "capabilities": { "db": true } }"#);
        assert!(!caps_off.webview);
        let (_, caps_on) = apply(r#"{ "capabilities": { "webview": true } }"#);
        assert!(caps_on.webview);
    }

    #[test]
    fn config_invalid_json_yields_defaults() {
        // A corrupt config must not panic — it logs and leaves defaults intact.
        let (cfg, caps) = apply("{ this is not json");
        assert_eq!(cfg.render_mode, RenderMode::default());
        assert!(!caps.db);
        assert!(!caps.can_read_fs());
    }
}
