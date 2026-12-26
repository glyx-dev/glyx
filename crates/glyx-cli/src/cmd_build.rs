use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::snapshot_blob;
use super::{
    read_project_name, read_dev_config, is_native_project,
    build_app_bundle, resolve_config_json, platform_to_rust_target,
    ensure_rust_target, binary_name, find_or_build_runner,
    glyx_home, pm,
};

pub(super) fn cmd_build(
    target: Option<&str>,
    mode: &str,
    check_performance: bool,
    perf_budget: f64,
    perf_duration: u64,
    p: pm::Pm,
    icupkg: Option<PathBuf>,
) -> Result<()> {
    let project_name = read_project_name()
        .context("Run `glyx build` from the project root (where glyx.config.ts or package.json lives)")?;

    let bin_path = match mode {
        "snapshot" => build_snapshot_mode(target, &project_name, p, icupkg.clone())?,
        "bundle"   => build_bundle_mode(target, &project_name, p)?,
        "portable" => build_portable_mode(target, &project_name, p)?,
        other => bail!("Unknown build mode '{other}'. Use: snapshot, bundle, portable"),
    };

    // Ship icudtl.dat next to the binary: trimmed to the app's locales so packaged apps stay light, or
    // the full data if it cannot be trimmed here (V8 projects only; QuickJS has no ICU).
    if let Some(ref bin) = bin_path {
        if let Some(dir) = bin.parent().filter(|_| embedded_icu_len(bin) == 0) {
            // Not a warning: the runner has no ICU data of its own, so the app would throw on its first `Intl` call.
            super::icu_trim::trim_icu_for_app(&project_name, dir, icupkg)
                .context("could not get the ICU data (icudtl.dat) the app needs for Intl and toLocaleString()")?;
        }
    }

    // The font files the app declares in `fonts`, next to the binary where the runtime looks for them.
    if let Some(dir) = bin_path.as_deref().and_then(|b| b.parent()) {
        if let Err(e) = copy_app_fonts(dir) {
            log::warn!("fonts not copied: {e}");
        }
    }

    // `public/`, `assets/` and `migrations/` next to the binary too, so the built app works when started from its own folder
    // (an image at `./public/logo.svg` is found relative to where the app is started, not relative to the project).
    if let Some(dir) = bin_path.as_deref().and_then(|b| b.parent()) {
        if let Err(e) = super::copy_static_folders(Path::new("."), dir) {
            log::warn!("static folders not copied: {e}");
        }
    }

    if check_performance {
        if let Some(bin) = &bin_path {
            run_perf_check(bin, perf_budget, perf_duration)?;
        } else {
            log::warn!("--check-performance: no binary path available, skipping");
        }
    }

    Ok(())
}

/// Copy the files named in the config's `fonts` list into `dir`, keeping their relative paths (the runtime looks beside the binary first).
/// A file that is missing stops the build with its name: a font that silently fell back would only show as wrong text later.
fn copy_app_fonts(dir: &Path) -> Result<()> {
    let json = resolve_config_json().unwrap_or_default();
    let Ok(cfg) = serde_json::from_str::<serde_json::Value>(&json) else { return Ok(()) };
    let Some(fonts) = cfg.get("fonts").and_then(|f| f.as_array()) else { return Ok(()) };
    for entry in fonts {
        let src = match entry {
            serde_json::Value::String(s) => s.as_str(),
            other => other.get("src").and_then(|s| s.as_str()).unwrap_or(""),
        };
        if src.is_empty() { continue; }
        let from = Path::new(src);
        if from.is_absolute() { continue; }      // installed elsewhere: the app uses it where it is
        if !from.exists() { bail!("the font file `{src}` in `fonts` does not exist"); }
        let to = dir.join(from);
        if let Some(parent) = to.parent() { std::fs::create_dir_all(parent)?; }
        std::fs::copy(from, &to).with_context(|| format!("copy {src}"))?;
        println!("  ✓ font {src}");
    }
    Ok(())
}

/// Launch the built binary with GLYX_PERF_CHECK, capture stdout, and report results.
pub(super) fn run_perf_check(bin: &Path, budget_ms: f64, duration_secs: u64) -> Result<()> {
    println!();
    println!("Running performance check ({duration_secs}s at {budget_ms}ms budget)...");
    let config_json = super::resolve_config_json().unwrap_or_default();
    let output = Command::new(bin)
        .env("GLYX_PERF_CHECK", format!("{duration_secs}:{budget_ms}"))
        .env("GLYX_CONFIG_JSON", &config_json)
        .output()
        .with_context(|| format!("Failed to launch {}", bin.display()))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let result_line = stdout.lines()
        .find(|l| l.starts_with("GLYX_PERF_RESULT:"))
        .map(|l| l.trim_start_matches("GLYX_PERF_RESULT:").trim());

    if let Some(json) = result_line {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        let violations  = v["violations"].as_u64().unwrap_or(0);
        let avg_ms      = v["avgFrameMs"].as_f64().unwrap_or(0.0);
        let p99_ms      = v["p99FrameMs"].as_f64().unwrap_or(0.0);
        let fps         = v["fps"].as_f64().unwrap_or(0.0);
        println!("  FPS: {fps:.0}  avg: {avg_ms:.1}ms  P99: {p99_ms:.1}ms  violations: {violations}");
        if violations > 0 || !output.status.success() {
            println!("✗ Performance check FAILED — {violations} budget violation(s)");
            std::process::exit(1);
        } else {
            println!("✓ Performance check PASSED");
        }
    } else if !output.status.success() {
        println!("✗ Performance check: app exited with error");
        std::process::exit(1);
    } else {
        println!("⚠ Performance check: no result data (app did not emit GLYX_PERF_RESULT)");
    }
    Ok(())
}

/// snapshot mode — self-contained exe with embedded V8 snapshot + embedded app JS (a QuickJS project
/// embeds no snapshot, only the JS).
///
/// For native projects: `cargo build --release -p <project_name>`
/// For JS-only projects: `cargo build --release --no-default-features -p glyx-runner`
///                        then rename the output binary to <project_name>[.exe]
pub(super) fn build_snapshot_mode(target: Option<&str>, project_name: &str, p: pm::Pm, icupkg: Option<PathBuf>) -> Result<Option<PathBuf>> {
    println!("[snapshot mode] JS bundle → V8 snapshot + embedded app.js → self-contained binary");

    let Some((entry, output)) = read_dev_config() else {
        println!("⚠ No dev.entry in glyx config — falling back to portable mode");
        return build_portable_mode(target, project_name, p);
    };

    // 1. Build the app bundle (embedded in binary, eval'd at runtime)
    println!("Bundling JS: {} → {}", entry, output);
    pm::js_bundle(p, &entry, &output, /*minify=*/false, pm::SourceMap::Kept, !super::read_keep_test_ids())
        .context("JS build failed")?;
    println!("✓ JS bundled (dev output)");
    let bundle = build_app_bundle(project_name, &entry, p).context("app bundle build failed")?;
    println!("✓ App bundle: {} ({} KB)", bundle.display(), std::fs::metadata(&bundle)?.len() / 1024);

    // 2. Create V8 snapshot (stubs + polyfills ONLY — app is eval'd separately
    // at runtime). A QuickJS project has no use for one (its runner never reads the snapshot
    // section), so it skips the snapshot, and with it the download of the release's.
    // A published CLI has no snapshot toolchain, so it downloads the
    // release's signed base snapshot (see snapshot_blob.rs). If that is not
    // available (offline, no blob for this platform, a project with its own
    // js/polyfills.js) fall back to bundle mode instead of hard-failing the build;
    // a blob whose signature does not verify is NOT a fallback case and stops the build.
    let engine = super::read_engine_from_config();
    let snap = if !needs_v8_snapshot(&engine) {
        println!("✓ {engine} engine: no V8 snapshot needed");
        None
    } else { match create_snapshot_for_build(project_name) {
        Ok(s) => Some(s),
        Err(e) => {
            let msg = e.to_string();
            if msg.contains(snapshot_blob::UNAVAILABLE_MARKER)
                || msg.contains("Not running from inside the glyx source workspace")
                || msg.contains("Could not find glyx home directory")
                || msg.contains("Failed to build glyx-snapshot")
                || msg.contains("glyx-snapshot binary not found")
            {
                println!("⚠  {msg}");
                println!("   Falling back to bundle mode (the app's JavaScript ships next to the binary).");
                return build_bundle_mode(target, project_name, p);
            }
            return Err(e).context("V8 snapshot creation failed");
        }
    } };

    // 3. Resolve config to JSON and embed it
    let abs_bundle = std::env::current_dir()?.join(&bundle);
    let config_json = resolve_config_json().context("failed to resolve glyx config")?;
    std::fs::create_dir_all("target/glyx")?;
    let resolved_cfg = PathBuf::from("target/glyx/glyx.config.resolved.json");
    std::fs::write(&resolved_cfg, &config_json)?;
    let abs_config = std::env::current_dir()?.join(&resolved_cfg);

    let bin_path = if is_native_project() {
        // Native: build the app's own binary (compile-time embedding via build.rs)
        cargo_build_release(target, project_name, snap.as_deref(), Some(&abs_bundle), Some(&abs_config))?
    } else {
        // JS-only: copy cached prod runner and append payload as binary trailer — no cargo needed.
        // Without a snapshot the trailer's snapshot section is empty.
        let snap = match snap {
            Some(s) => s,
            None => {
                let empty = std::env::current_dir()?.join(format!("target/glyx/{project_name}.snapshot"));
                std::fs::create_dir_all("target/glyx")?;
                std::fs::write(&empty, b"")?;
                empty
            }
        };
        append_trailer_snapshot(target, project_name, &snap, &abs_bundle, &abs_config, icupkg)?
    };

    // Build cap DLLs declared in glyx.config and place them next to the binary.
    let caps = super::read_capabilities_from_config();
    if !caps.is_empty() {
        let bin_dir = bin_path.parent().unwrap_or(Path::new("target/release"));
        stage_cap_dlls(&caps, target, bin_dir).context("capability module staging failed")?;
        super::write_caps_lock(bin_dir).context("failed to write glyx-caps.lock")?;
    }

    let _ = std::fs::write("target/glyx/build-mode", "snapshot");

    println!();
    println!("✓ Build complete [snapshot]: {}", bin_path.display());
    println!("  Binary is self-contained — no external JS files required");
    println!("  Startup: V8 restore ~50ms + app eval ~200ms ≈ 2-5× faster than dev mode");
    Ok(Some(bin_path))
}

/// bundle mode — minified bundle alongside binary (easy JS updates, no recompile)
pub(super) fn build_bundle_mode(target: Option<&str>, project_name: &str, p: pm::Pm) -> Result<Option<PathBuf>> {
    println!("[bundle mode] JS bundle → minified JS shipped alongside binary");

    if let Some((entry, _output)) = read_dev_config() {
        let bundle_src = build_app_bundle(project_name, &entry, p).context("app bundle build failed")?;
        let output_js = read_dev_config().map(|(_, o)| o).unwrap_or_else(|| "js/app.js".into());
        std::fs::copy(&bundle_src, &output_js).with_context(|| format!("copy bundle to {output_js}"))?;
        println!("✓ Bundle → {} ({} KB)", output_js, std::fs::metadata(&output_js)?.len() / 1024);
    } else {
        println!("⚠ No dev.entry in glyx config — skipping JS bundle");
    }

    let bin_path = if is_native_project() {
        cargo_build_release(target, project_name, None, None, None)?
    } else {
        copy_prod_runner_as(target, project_name)?
    };

    // Build cap DLLs and place them next to the binary.
    let caps = super::read_capabilities_from_config();
    if !caps.is_empty() {
        let bin_dir = bin_path.parent().unwrap_or(Path::new("target/release"));
        stage_cap_dlls(&caps, target, bin_dir).context("capability module staging failed")?;
        super::write_caps_lock(bin_dir).context("failed to write glyx-caps.lock")?;
    }

    let _ = std::fs::create_dir_all("target/glyx");
    let _ = std::fs::write("target/glyx/build-mode", "bundle");
    println!();
    println!("✓ Build complete [bundle]: {}", bin_path.display());
    println!("  Ship: {} + js/ + glyx config", bin_path.display());
    println!("  To update JS: replace js/app.js without recompiling Rust");
    Ok(Some(bin_path))
}

/// portable mode — JS alongside binary (readable, easiest to patch)
pub(super) fn build_portable_mode(target: Option<&str>, project_name: &str, p: pm::Pm) -> Result<Option<PathBuf>> {
    println!("[portable mode] JS files shipped alongside binary");

    if let Some((entry, output)) = read_dev_config() {
        println!("Bundling JS: {} → {}", entry, output);
        pm::js_bundle(p, &entry, &output, /*minify=*/false, pm::SourceMap::Kept, !super::read_keep_test_ids())
            .context("JS build failed")?;
        println!("✓ JS built: {}", output);
    } else {
        println!("⚠ No dev.entry in glyx config — skipping JS build");
    }

    let bin_path = if is_native_project() {
        cargo_build_release(target, project_name, None, None, None)?
    } else {
        copy_prod_runner_as(target, project_name)?
    };

    // Build cap DLLs and place them next to the binary.
    let caps = super::read_capabilities_from_config();
    if !caps.is_empty() {
        let bin_dir = bin_path.parent().unwrap_or(Path::new("target/release"));
        stage_cap_dlls(&caps, target, bin_dir).context("capability module staging failed")?;
        super::write_caps_lock(bin_dir).context("failed to write glyx-caps.lock")?;
    }

    let _ = std::fs::create_dir_all("target/glyx");
    let _ = std::fs::write("target/glyx/build-mode", "portable");
    println!();
    println!("✓ Build complete [portable]: {}", bin_path.display());
    println!("  Ship: {} + js/ + glyx config", bin_path.display());
    Ok(Some(bin_path))
}

/// For JS-only snapshot builds: copy the cached prod runner and append the payload
/// (snapshot blob + app JS + config) as a binary trailer.  No cargo invocation needed.
///
/// Footer v1 layout (last 72 bytes):
///   Offset  Size  Field
///    0       8    snap_offset  u64 LE
///    8       8    snap_len     u64 LE
///   16       8    js_offset    u64 LE
///   24       8    js_len       u64 LE
///   32       8    cfg_offset   u64 LE
///   40       8    cfg_len      u64 LE
///   48       4    version      u32 LE  = 1
///   52       4    flags        u32 LE  bit 0 = `FLAG_PRECOMPILED_JS`: the JS section is
///                              [u32 LE n][n bytes: the app compiled by the embedded runner's
///                              engine (QuickJS bytecode)][the source]; other bits reserved
///   56       4    crc32        u32 LE  CRC32 of snap+js+cfg payload bytes
///   60       4    icu_len      u32 LE  the ICU data right before the snapshot; 0 = `icudtl.dat` ships next to the exe
///   64       8    magic        u64 LE  = b"GLYXTRL"
///
/// Cross-compilation note: the runner binary must match the target OS/arch.
/// For cross-targets, run `glyx runtime build` on the target machine first,
/// then copy the runner to `~/.glyx/runners/prod/` on the build machine.
pub(super) fn append_trailer_snapshot(
    target:       Option<&str>,
    project_name: &str,
    snapshot:     &Path,
    app_js:       &Path,
    app_config:   &Path,
    icupkg:       Option<PathBuf>,
) -> Result<PathBuf> {
    if target.is_some() {
        println!("⚠ Cross-compilation for JS-only snapshot: the cached runner must be built for the target platform.");
        println!("  On the target machine: run `glyx runtime build` then copy the prod runner to");
        println!("  ~/.glyx/runners/prod/glyx-runner on your build machine.");
    }

    let runner = find_or_build_runner(false, &super::read_engine_from_config())
        .context("Could not find or build prod glyx-runner. Run `glyx runtime build`.")?;

    std::fs::create_dir_all("target/release")?;
    let dest = PathBuf::from("target/release").join(binary_name(project_name));
    std::fs::copy(&runner, &dest)
        .with_context(|| format!("copy runner → {}", dest.display()))?;

    let snap_bytes   = std::fs::read(snapshot) .with_context(|| format!("read {}", snapshot.display()))?;
    let js_source    = std::fs::read(app_js)   .with_context(|| format!("read {}", app_js.display()))?;
    let config_bytes = std::fs::read(app_config).with_context(|| format!("read {}", app_config.display()))?;

    // QuickJS evaluates source on every launch unless the app is already compiled: have the runner just copied (the very engine that
    // will load it) compile the app, and store that ahead of the source (which stays, as the fallback).
    let (js_section, flags) = match precompile_with_runner(&dest, app_js, snapshot, &super::read_engine_from_config()) {
        Some(compiled) => {
            let mut section = Vec::with_capacity(4 + compiled.len() + js_source.len());
            section.extend_from_slice(&(compiled.len() as u32).to_le_bytes());
            section.extend_from_slice(&compiled);
            section.extend_from_slice(&js_source);
            println!("✓ App precompiled for {}: {} KB ({}) ahead of the {} KB source", super::read_engine_from_config(), compiled.len() / 1024,
                if super::read_engine_from_config() == "quickjs" { "bytecode" } else { "V8 code cache" }, js_source.len() / 1024);
            (section, FLAG_PRECOMPILED_JS)
        }
        None => (js_source, 0),
    };

    // An update replaces only the executable, so an app that updates itself carries its ICU data inside: the `icudtl.dat` already
    // installed next to it may be one that an earlier version trimmed too far, or missing.
    let icu = if updates_itself(&config_bytes) {
        let dir = PathBuf::from("target/glyx/icu-embedded");
        let _ = std::fs::remove_file(PathBuf::from("target/release/icudtl.dat"));
        match super::icu_trim::trim_icu_for_app(project_name, &dir, icupkg)
            .context("could not get the ICU data the app needs for Intl and toLocaleString()")?
        {
            Some(dat) => std::fs::read(&dat).with_context(|| format!("read {}", dat.display()))?,
            None => Vec::new(), // QuickJS has no ICU
        }
    } else {
        Vec::new()
    };

    write_trailer(&dest, &TrailerBytes { icu, snapshot: snap_bytes, js: js_section, config: config_bytes, flags })?;
    println!("✓ Binary: {} (no cargo recompile)", dest.display());

    Ok(std::env::current_dir()?.join(dest))
}

/// Footer `flags` bit 0: the JS section starts with the app compiled by the embedded runner's engine (see `append_trailer_snapshot`).
pub(super) const FLAG_PRECOMPILED_JS: u32 = 1;

/// Has `runner` (the exe the app is about to be embedded in) compile `app_js` for its own engine: `glyx-runner --glyx-compile-js`
/// (QuickJS bytecode, or V8's code cache; either loads only into the build that wrote it). `None`, with a note, when the runner is too old
/// to know the flag or the compile fails, so the build carries on with the source alone.
/// `GLYX_NO_PRECOMPILE=1` turns it off (to compare, or to ship the source alone).
fn precompile_with_runner(runner: &Path, app_js: &Path, snapshot: &Path, engine: &str) -> Option<Vec<u8>> {
    let _ = engine; // both engines have a precompiled form; the runner says if it has none (exit 2)
    if std::env::var("GLYX_NO_PRECOMPILE").as_deref() == Ok("1") { return None; }
    let out = std::env::temp_dir().join(format!("glyx-precompiled-{}.bin", std::process::id()));
    let status = std::process::Command::new(runner).arg("--glyx-compile-js").arg(app_js).arg(&out).arg(snapshot).status();
    let result = match status {
        Ok(s) if s.success() => std::fs::read(&out).ok().filter(|b| !b.is_empty()),
        Ok(s) if s.code() == Some(2) => None,
        Ok(s) => { println!("⚠ precompiling the app failed (exit {:?}); shipping the source alone, which QuickJS parses at launch.", s.code()); None }
        Err(e) => { println!("⚠ could not run the runner to precompile the app ({e}); shipping the source alone."); None }
    };
    let _ = std::fs::remove_file(&out);
    result
}

/// Append a GLYXTRL trailer (snapshot + JS + config + footer) onto `dest`,
/// which must not already have one (offsets are computed from `dest`'s
/// current length — call `strip_trailer` first if re-trailering a binary
/// that might already carry one, e.g. after a tool like rcedit rewrote it).
///
/// Shared by `append_trailer_snapshot` (initial build) and `cmd_package`'s
/// icon-embedding step (rcedit rewrites the PE image and discards anything
/// appended past the end of the file it recognizes, so the trailer must be
/// re-written — with fresh offsets — after rcedit runs, not just copied).
/// How many times, and how long between tries, to wait for a file another process holds (see [`retry_while_locked`]). About 9 s in all.
const LOCK_RETRIES: u32 = 12;
const LOCK_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// Whether `e` is Windows saying another process has the file open (ERROR_SHARING_VIOLATION 32, ERROR_LOCK_VIOLATION 33). Never true
/// elsewhere: on Unix those numbers mean something else.
fn is_locked_by_another_process(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32) | Some(33))
}

/// Run `op`, and if it fails only because another process holds the file, try again after `delay`, up to `tries` times in all. Any
/// other error is returned at once, and the last error is returned when the tries run out.
fn retry_while_locked<T>(tries: u32, delay: std::time::Duration, mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut attempt = 1;
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if is_locked_by_another_process(&e) && attempt < tries => {
                attempt += 1;
                std::thread::sleep(delay);
            }
            Err(e) => return Err(e),
        }
    }
}

pub(super) fn write_trailer(dest: &Path, payload: &TrailerBytes) -> Result<u32> {
    use std::io::Write;
    let TrailerBytes { icu, snapshot: snap_bytes, js: js_bytes, config: config_bytes, flags } = payload;

    const MAGIC:   u64 = 0x4C52_5458_4F4C_4556; // b"GLYXTRL" little-endian
    const VERSION: u32 = 1;

    // CRC32 over the entire payload for integrity checking at runtime.
    let mut digest = crc32fast::Hasher::new();
    digest.update(snap_bytes);
    digest.update(js_bytes);
    digest.update(config_bytes);
    let crc32 = digest.finalize();

    let base_len    = std::fs::metadata(dest)?.len();
    // The runner maps the ICU data straight from the file, and ICU wants it 16-aligned.
    let padding     = if icu.is_empty() { 0 } else { base_len.next_multiple_of(16) - base_len };
    let snap_offset = base_len + padding + icu.len() as u64;
    let js_offset   = snap_offset + snap_bytes.len() as u64;
    let cfg_offset  = js_offset   + js_bytes.len()   as u64;

    // The runner was copied to `dest` a moment ago; on Windows an antivirus scan or the indexer can still hold the new file for a
    // second or two, and opening it then fails with a sharing violation. Wait it out instead of failing a first build.
    let mut file = retry_while_locked(LOCK_RETRIES, LOCK_RETRY_DELAY, || std::fs::OpenOptions::new().append(true).open(dest))
        .with_context(|| format!("open {} for append", dest.display()))?;

    file.write_all(&[0u8; 16][..padding as usize]).context("write ICU data")?;
    file.write_all(icu)         .context("write ICU data")?;
    file.write_all(snap_bytes)  .context("write snapshot")?;
    file.write_all(js_bytes)    .context("write app JS")?;
    file.write_all(config_bytes).context("write config")?;

    // Footer v1 (72 bytes): 6 × u64 offsets/lengths, 4 × u32 metadata, 1 × u64 magic.
    file.write_all(&snap_offset.to_le_bytes())               .context("write footer")?;
    file.write_all(&(snap_bytes.len() as u64).to_le_bytes()) .context("write footer")?;
    file.write_all(&js_offset.to_le_bytes())                 .context("write footer")?;
    file.write_all(&(js_bytes.len() as u64).to_le_bytes())   .context("write footer")?;
    file.write_all(&cfg_offset.to_le_bytes())                .context("write footer")?;
    file.write_all(&(config_bytes.len() as u64).to_le_bytes()).context("write footer")?;
    file.write_all(&VERSION.to_le_bytes())                   .context("write footer")?;
    file.write_all(&flags.to_le_bytes())                     .context("write footer")?;
    file.write_all(&crc32.to_le_bytes())                     .context("write footer")?;
    file.write_all(&u32::try_from(icu.len())?.to_le_bytes()) .context("write footer")?; // the ICU data ends where the snapshot starts
    file.write_all(&MAGIC.to_le_bytes())                     .context("write footer")?;

    println!("✓ Trailer: snapshot={} KB  js={} KB  config={} B  crc32={:#010x}",
        snap_bytes.len() / 1024, js_bytes.len() / 1024, config_bytes.len(), crc32);

    Ok(crc32)
}

/// Footer size in bytes (v1): 6×u64 + 4×u32 + 1×u64 = 72. Mirrors
/// glyx-runner's own `FOOTER_SIZE` constant — keep in sync.
const TRAILER_FOOTER_SIZE: u64 = 72;
const TRAILER_MAGIC: u64 = 0x4C52_5458_4F4C_4556;

/// Parsed trailer payload, as read back by `strip_trailer`.
pub(super) struct TrailerBytes {
    /// The app's ICU data, empty when it ships as `icudtl.dat` next to the executable.
    pub icu:      Vec<u8>,
    pub snapshot: Vec<u8>,
    pub js:       Vec<u8>,
    pub config:   Vec<u8>,
    /// The footer's flags, so re-trailering keeps what the JS section means.
    pub flags:    u32,
}

/// If `path` carries a valid GLYXTRL trailer, read its payload out, truncate
/// the file back to its pre-trailer (bare runner) length, and return the
/// payload. Returns `Ok(None)` if no trailer is present — e.g. a workspace-
/// member app whose config is compiled in rather than appended.
///
/// Used by `cmd_package` to survive rcedit's icon patch: extract, let rcedit
/// rewrite the now-bare runner exe, then `write_trailer` back on with fresh
/// offsets (rcedit changes the runner's byte length, so the old offsets would
/// no longer line up even if the same trailer bytes were just reappended).
pub(super) fn strip_trailer(path: &Path) -> Result<Option<TrailerBytes>> {
    use std::io::{Read, Seek, SeekFrom};

    let mut f = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let flen = f.metadata()?.len();
    if flen < TRAILER_FOOTER_SIZE { return Ok(None); }

    f.seek(SeekFrom::End(-(TRAILER_FOOTER_SIZE as i64)))?;
    let mut footer = [0u8; 72];
    if f.read_exact(&mut footer).is_err() { return Ok(None); }

    let magic = u64::from_le_bytes(footer[64..72].try_into().unwrap());
    if magic != TRAILER_MAGIC { return Ok(None); }

    let snap_off = u64::from_le_bytes(footer[0..8].try_into().unwrap());
    let snap_len = u64::from_le_bytes(footer[8..16].try_into().unwrap()) as usize;
    let js_off   = u64::from_le_bytes(footer[16..24].try_into().unwrap());
    let js_len   = u64::from_le_bytes(footer[24..32].try_into().unwrap()) as usize;
    let cfg_off  = u64::from_le_bytes(footer[32..40].try_into().unwrap());
    let cfg_len  = u64::from_le_bytes(footer[40..48].try_into().unwrap()) as usize;
    let flags    = u32::from_le_bytes(footer[52..56].try_into().unwrap());

    let icu_len  = u32::from_le_bytes(footer[60..64].try_into().unwrap());
    let runner_len = snap_off.checked_sub(icu_len as u64).context("the trailer's ICU section does not fit")?;

    let mut icu = vec![0u8; icu_len as usize];
    f.seek(SeekFrom::Start(runner_len))?;
    f.read_exact(&mut icu).context("read trailer ICU section")?;

    let mut snapshot = vec![0u8; snap_len];
    f.seek(SeekFrom::Start(snap_off))?;
    f.read_exact(&mut snapshot).context("read trailer snapshot section")?;

    let mut js = vec![0u8; js_len];
    f.seek(SeekFrom::Start(js_off))?;
    f.read_exact(&mut js).context("read trailer js section")?;

    let mut config = vec![0u8; cfg_len];
    f.seek(SeekFrom::Start(cfg_off))?;
    f.read_exact(&mut config).context("read trailer config section")?;

    drop(f);
    // Truncate back to the bare runner (everything before the trailer).
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    file.set_len(runner_len)?;

    Ok(Some(TrailerBytes { icu, snapshot, js, config, flags }))
}

/// Whether the resolved config turns the `updater` capability on.
fn updates_itself(config: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(config).ok()
        .and_then(|c| c.pointer("/capabilities/updater").and_then(|v| v.as_bool())).unwrap_or(false)
}

/// The length of the ICU data inside `exe` (see `append_trailer_snapshot`); 0 when it has none, or no trailer.
pub(super) fn embedded_icu_len(exe: &Path) -> u32 {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<[u8; 72]> {
        let mut f = std::fs::File::open(exe)?;
        f.seek(SeekFrom::End(-(TRAILER_FOOTER_SIZE as i64)))?;
        let mut footer = [0u8; 72];
        f.read_exact(&mut footer)?;
        Ok(footer)
    };
    match read() {
        Ok(f) if f[64..72] == TRAILER_MAGIC.to_le_bytes() => u32::from_le_bytes([f[60], f[61], f[62], f[63]]),
        _ => 0,
    }
}

/// For JS-only bundle/portable builds: find the cached prod runner and copy it
/// to target/release/<project_name>[.exe], simulating a cargo build output.
pub(super) fn copy_prod_runner_as(target: Option<&str>, project_name: &str) -> Result<PathBuf> {
    if target.is_some() {
        println!("⚠ Cross-compilation for JS-only projects uses glyx-runner from glyx workspace.");
        println!("  Run `glyx runtime build` first to build the runner for the host platform,");
        println!("  then use `glyx build` (snapshot mode) for embedded cross-target binaries.");
    }

    let runner = find_or_build_runner(false, &super::read_engine_from_config())
        .context("Could not find or build prod glyx-runner. Run `glyx runtime build`.")?;

    std::fs::create_dir_all("target/release")?;
    let dest = PathBuf::from("target/release").join(binary_name(project_name));
    std::fs::copy(&runner, &dest)
        .with_context(|| format!("copy runner → {}", dest.display()))?;

    println!("✓ Runtime: {} → {}", runner.display(), dest.display());
    Ok(std::env::current_dir()?.join(dest))
}

/// Shared cargo build --release helper. Returns the path to the produced binary.
pub(super) fn cargo_build_release(
    target: Option<&str>,
    project_name: &str,
    snapshot: Option<&Path>,
    app_js: Option<&Path>,
    app_config: Option<&Path>,
) -> Result<PathBuf> {
    let rust_target = target.map(platform_to_rust_target).transpose()?;
    // --no-default-features drops "dev" (hot-reload) for a lean prod binary,
    // but it also drops the engine feature — glyx-core::run() needs `v8` or
    // `quickjs` explicitly re-added, or it fails to compile (its `rt` local
    // is cfg-gated on one of them, not linked by default once neither is
    // implied). Read from glyx.config's "engine" field (default "v8").
    let engine = super::read_engine_from_config();
    let mut args = vec!["build", "--release", "--no-default-features", "--features", &engine, "-p", project_name];
    let target_str;
    if let Some(ref t) = rust_target {
        target_str = t.to_string();
        args.push("--target");
        args.push(&target_str);
        println!("Building for target: {}", t);
        ensure_rust_target(t)?;
    } else {
        println!("Building for host platform");
    }

    let mut cmd = Command::new("cargo");
    cmd.args(&args).env("RUST_LOG", "warn");
    if let Some(snap) = snapshot {
        cmd.env("GLYX_APP_SNAPSHOT", snap);
        println!("Embedding snapshot: {}", snap.display());
    }
    if let Some(js) = app_js {
        cmd.env("GLYX_APP_JS", js);
        println!("Embedding app JS:   {}", js.display());
    }
    if let Some(cfg) = app_config {
        cmd.env("GLYX_APP_CONFIG", cfg);
        println!("Embedding config:   {}", cfg.display());
    }
    let status = cmd.status().context("Failed to run `cargo build`")?;
    if !status.success() { bail!("cargo build failed"); }

    let rel = if let Some(ref t) = rust_target {
        PathBuf::from(format!("target/{}/release/{}", t, binary_name(project_name)))
    } else {
        PathBuf::from(format!("target/release/{}", binary_name(project_name)))
    };
    // In a cargo workspace (e.g. the examples) the binary lands in the
    // workspace's target/, not the app folder's: return where it really is,
    // so the ICU data and capability modules go next to it.
    if !rel.exists() {
        if let Some(root) = super::find_workspace_root()? {
            let in_ws = root.join(&rel);
            if in_ws.exists() { return Ok(in_ws); }
        }
    }
    Ok(rel)
}

/// Build all capability DLLs declared in glyx.config and copy them next to `dest`.
///
/// Each cap crate (`glyx-cap-audio`, `glyx-cap-camera`, etc.) is built as a
/// `cdylib` via `cargo build --release -p glyx-cap-<name>`.  The resulting
/// shared library is copied into `dest` so the runner can find it at startup.
pub fn build_cap_dlls(caps: &[String], target: Option<&str>, dest: &Path) -> Result<()> {
    if caps.is_empty() { return Ok(()); }

    let rust_target = target.map(super::platform_to_rust_target).transpose()?;
    let (dll_prefix, dll_ext) = if cfg!(target_os = "windows") {
        ("", "dll")
    } else if cfg!(target_os = "macos") {
        ("lib", "dylib")
    } else {
        ("lib", "so")
    };

    // When run from an app subdir (e.g. `examples/media-player`), `cargo` walks
    // up to the glyx workspace root and emits the cdylib into the workspace
    // `target/` dir. Resolve that root explicitly so our source path matches
    // where the artifact actually lands.
    let home = super::glyx_home().ok();
    let profile_dir = if let Some(ref t) = rust_target {
        format!("target/{t}/release")
    } else {
        "target/release".to_string()
    };

    for cap in caps {
        let pkg = format!("glyx-cap-{cap}");
        // cdylib stem: glyx_cap_<name>  (hyphens → underscores)
        let stem = pkg.replace('-', "_");

        let mut args = vec!["build", "--release", "-p", pkg.as_str()];
        let target_str;
        if let Some(ref t) = rust_target {
            target_str = t.to_string();
            args.push("--target");
            args.push(&target_str);
        }

        println!("Building cap DLL: {pkg}...");
        let mut cargo = Command::new("cargo");
        cargo.args(&args).env("RUST_LOG", "warn");
        if let Some(ref h) = home { cargo.current_dir(h); }
        let status = cargo
            .status()
            .with_context(|| format!("Failed to run cargo build for {pkg}"))?;
        if !status.success() { bail!("cargo build for {pkg} failed"); }

        let lib_name = format!("{dll_prefix}{stem}.{dll_ext}");
        let src = if let Some(ref h) = home {
            h.join(&profile_dir).join(&lib_name)
        } else {
            PathBuf::from(&profile_dir).join(&lib_name)
        };

        if !src.exists() {
            bail!("Expected DLL at {} but not found after build", src.display());
        }

        std::fs::create_dir_all(dest)?;
        // Named the way the runtime's loader looks for it (no `lib` prefix).
        let dst = dest.join(cap_file_name(cap, cap_os(rust_target.as_deref())));
        // cargo may have put it there already (workspace target = dest).
        let same = std::fs::canonicalize(&src).ok().zip(std::fs::canonicalize(&dst).ok()).is_some_and(|(a, b)| a == b);
        if !same {
            std::fs::copy(&src, &dst)
                .with_context(|| format!("copy {} → {}", src.display(), dst.display()))?;
        }
        println!("  ✓ {} → {}", src.display(), dst.display());
    }
    Ok(())
}

// ── Capability modules: build (source checkout) or download (everyone else) ──

/// Capabilities the release workflow publishes signed modules for.
pub(crate) const PUBLISHED_CAPS: &[&str] = &["audio", "camera", "gamepad", "hid", "ai"];

/// Where a staged capability module came from.
#[derive(Debug, PartialEq)]
pub enum CapSource {
    /// Built from the glyx source checkout — unsigned; only a dev runner may
    /// load it (with signature checks skipped).
    BuiltLocally,
    /// The signed release module (+ `.sig`) for this CLI version.
    DownloadedSigned,
}

/// OS family of a Rust target triple (or of this machine for `None`).
pub(crate) fn cap_os(rust_target: Option<&str>) -> &'static str {
    match rust_target {
        Some(t) if t.contains("windows") => "windows",
        Some(t) if t.contains("apple") || t.contains("darwin") => "macos",
        Some(_) => "linux",
        None if cfg!(target_os = "windows") => "windows",
        None if cfg!(target_os = "macos") => "macos",
        None => "linux",
    }
}

/// CPU family of a Rust target triple (or of this machine for `None`): `"x64"` or `"arm64"`.
/// Only macOS ships both, so it only changes a release asset name there.
pub(crate) fn cap_arch(rust_target: Option<&str>) -> &'static str {
    match rust_target {
        Some(t) if t.starts_with("aarch64") || t.starts_with("arm64") => "arm64",
        Some(_) => "x64",
        None if cfg!(target_arch = "aarch64") => "arm64",
        None => "x64",
    }
}

fn cap_ext(os: &str) -> &'static str {
    match os { "windows" => "dll", "macos" => "dylib", _ => "so" }
}

/// The file name the runtime's loader looks for next to the runner:
/// `glyx_cap_<name>.<ext>` — no `lib` prefix on any OS (see
/// `cap_loader::try_load_dynamic`).
pub(crate) fn cap_file_name(cap: &str, os: &str) -> String {
    format!("glyx_cap_{}.{}", cap.replace('-', "_"), cap_ext(os))
}

/// The `ai` module built with AVX2, FMA and F16C (`glyx_cap_ai_avx2.<ext>`). The runtime picks it over the plain one when the CPU can run it
/// (`cap_loader::load_ai`); only x86-64 has one, and only `ai`.
pub(crate) fn cap_avx2_file_name(os: &str) -> String {
    format!("glyx_cap_ai_avx2.{}", cap_ext(os))
}

/// Its release asset name: `glyx_cap_ai_avx2-<os>.<ext>` (Intel macOS: `-macos-x64`).
pub(crate) fn cap_avx2_release_asset(os: &str, arch: &str) -> String {
    let platform = if os == "macos" && arch == "x64" { "macos-x64" } else { os };
    format!("glyx_cap_ai_avx2-{platform}.{}", cap_ext(os))
}

/// Whether a release has an AVX2 build of `cap` for this platform: `ai` on x86-64 Windows, Linux and Intel macOS.
pub(crate) fn has_avx2_variant(cap: &str, os: &str, arch: &str) -> bool {
    cap == "ai" && arch == "x64" && matches!(os, "windows" | "linux" | "macos")
}

/// The release asset name (`release.yml`): `glyx_cap_<name>-<os>.<ext>`. Intel macOS has its own
/// module, `glyx_cap_<name>-macos-x64.dylib`; the unsuffixed macOS name stays Apple silicon, so
/// releases that predate Intel keep working.
pub(crate) fn cap_release_asset(cap: &str, os: &str, arch: &str) -> String {
    let platform = if os == "macos" && arch == "x64" { "macos-x64" } else { os };
    format!("glyx_cap_{}-{platform}.{}", cap.replace('-', "_"), cap_ext(os))
}

/// Download URL for a release asset of this CLI version, honouring a
/// self-hosted mirror (`$GLYX_TOOLS_BASE/caps/<asset>`).
pub(crate) fn cap_asset_url(asset: &str, version: &str, mirror_base: Option<&str>) -> String {
    match mirror_base {
        Some(base) => format!("{}/{}", base.trim_end_matches('/'), super::tools::cap_mirror_path(asset)),
        None => format!("https://github.com/glyx-dev/glyx/releases/download/v{version}/{asset}"),
    }
}

/// Put the declared capability modules in `dest`. In the glyx source
/// checkout they're built from source (and a native build is the only thing
/// that can be); everywhere else — a JS developer who installed the CLI —
/// the signed modules for this CLI version are downloaded from the release.
pub fn stage_cap_dlls(caps: &[String], target: Option<&str>, dest: &Path) -> Result<CapSource> {
    if caps.is_empty() { return Ok(CapSource::DownloadedSigned); }
    if super::glyx_source_checkout().is_some() {
        build_cap_dlls(caps, target, dest)?;
        return Ok(CapSource::BuiltLocally);
    }
    let rust_target = target.map(super::platform_to_rust_target).transpose()?;
    download_cap_dlls(caps, cap_os(rust_target.as_deref()), cap_arch(rust_target.as_deref()), dest, env!("CARGO_PKG_VERSION"))?;
    Ok(CapSource::DownloadedSigned)
}

/// Whether `dest` already holds `cap`'s module + signature for `version`.
pub(crate) fn cap_is_staged(dest: &Path, file: &str, version: &str) -> bool {
    dest.join(file).is_file()
        && dest.join(format!("{file}.sig")).is_file()
        && std::fs::read_to_string(dest.join(format!("{file}.version")))
            .map(|v| v.trim() == version)
            .unwrap_or(false)
}

fn download_cap_dlls(caps: &[String], os: &str, arch: &str, dest: &Path, version: &str) -> Result<()> {
    let mirror = super::tools::tools_base();
    std::fs::create_dir_all(dest)?;
    for cap in caps {
        if !PUBLISHED_CAPS.contains(&cap.as_str()) {
            bail!("the `{cap}` capability module isn't published as a prebuilt download yet — \
                   it can only be built from the glyx source");
        }
        let file = cap_file_name(cap, os);
        if cap_is_staged(dest, &file, version) { continue; }
        let asset = cap_release_asset(cap, os, arch);
        println!("Downloading the `{cap}` capability module ({version})…");
        for (src, dst) in [(asset.clone(), file.clone()), (format!("{asset}.sig"), format!("{file}.sig"))] {
            let url = cap_asset_url(&src, version, mirror.as_deref());
            download_to(&url, &dest.join(&dst))
                .with_context(|| format!("download {url}"))?;
        }
        let _ = std::fs::write(dest.join(format!("{file}.version")), version);
        println!("  ✓ {}", dest.join(&file).display());

        // The AVX2 build of `ai`, next to the plain one: the runtime uses it on a CPU that can, and falls back to the plain one otherwise.
        // A release that does not have it (an older one) is not an error.
        if has_avx2_variant(cap, os, arch) {
            let vfile = cap_avx2_file_name(os);
            if cap_is_staged(dest, &vfile, version) { continue; }
            let vasset = cap_avx2_release_asset(os, arch);
            let mut got = true;
            for (src, dst) in [(vasset.clone(), vfile.clone()), (format!("{vasset}.sig"), format!("{vfile}.sig"))] {
                let url = cap_asset_url(&src, version, mirror.as_deref());
                if let Err(e) = download_to(&url, &dest.join(&dst)) {
                    println!("  (no AVX2 build of the `ai` module in this release: {e}; the plain build will be used)");
                    got = false;
                    break;
                }
            }
            if got {
                let _ = std::fs::write(dest.join(format!("{vfile}.version")), version);
                println!("  ✓ {} (used on CPUs with AVX2)", dest.join(&vfile).display());
            } else {
                let _ = std::fs::remove_file(dest.join(&vfile));
                let _ = std::fs::remove_file(dest.join(format!("{vfile}.sig")));
            }
        }
    }
    Ok(())
}

/// GET `url` into `dest` via a temp file + rename (never a half-written file).
fn download_to(url: &str, dest: &Path) -> Result<()> {
    let resp = ureq::get(url).call().map_err(|e| anyhow::anyhow!("{e}"))?;
    let tmp = dest.with_extension("part");
    let mut file = std::fs::File::create(&tmp)?;
    std::io::copy(&mut resp.into_reader(), &mut file)?;
    drop(file);
    std::fs::rename(&tmp, dest)
        .with_context(|| format!("replace {} (is an app still running from it?)", dest.display()))?;
    Ok(())
}

#[cfg(test)]
mod cap_staging_tests {
    use super::*;

    #[test]
    fn only_the_v8_engine_embeds_a_snapshot() {
        assert!(needs_v8_snapshot("v8"));
        assert!(!needs_v8_snapshot("quickjs"));
    }

    #[test]
    fn file_names_match_what_the_loader_and_the_release_use() {
        // Loader: no `lib` prefix on any OS (the old copy step used one on
        // macOS/Linux, so locally built modules never loaded there).
        assert_eq!(cap_file_name("audio", "windows"), "glyx_cap_audio.dll");
        assert_eq!(cap_file_name("audio", "macos"), "glyx_cap_audio.dylib");
        assert_eq!(cap_file_name("audio", "linux"), "glyx_cap_audio.so");
        // release.yml's asset names.
        assert_eq!(cap_release_asset("audio", "windows", "x64"), "glyx_cap_audio-windows.dll");
        assert_eq!(cap_release_asset("camera", "macos", "arm64"), "glyx_cap_camera-macos.dylib");
        assert_eq!(cap_release_asset("camera", "macos", "x64"), "glyx_cap_camera-macos-x64.dylib");
        assert_eq!(cap_release_asset("hid", "linux", "x64"), "glyx_cap_hid-linux.so");
    }

    fn locked() -> std::io::Error {
        std::io::Error::from_raw_os_error(32)
    }

    #[cfg(windows)]
    #[test]
    fn a_file_another_process_holds_is_waited_for() {
        let mut calls = 0;
        let got = retry_while_locked(5, std::time::Duration::from_millis(1), || {
            calls += 1;
            if calls < 3 { Err(locked()) } else { Ok("opened") }
        });
        assert_eq!(got.unwrap(), "opened");
        assert_eq!(calls, 3, "two failures, then the third try worked");
    }

    #[cfg(windows)]
    #[test]
    fn the_wait_ends_and_the_last_error_comes_back() {
        let mut calls = 0;
        let got: std::io::Result<()> = retry_while_locked(4, std::time::Duration::from_millis(1), || {
            calls += 1;
            Err(locked())
        });
        assert_eq!(got.unwrap_err().raw_os_error(), Some(32));
        assert_eq!(calls, 4, "it tried as many times as it was allowed to, and no more");
    }

    #[test]
    fn any_other_error_is_returned_at_once() {
        let mut calls = 0;
        let got: std::io::Result<()> = retry_while_locked(5, std::time::Duration::from_millis(1), || {
            calls += 1;
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "gone"))
        });
        assert_eq!(got.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        assert_eq!(calls, 1, "a missing file is not a reason to wait");
    }

    #[test]
    fn the_first_try_that_works_is_not_repeated() {
        let mut calls = 0;
        assert_eq!(retry_while_locked(5, std::time::Duration::from_millis(1), || { calls += 1; Ok(7) }).unwrap(), 7);
        assert_eq!(calls, 1);
    }

    #[test]
    fn the_avx2_build_of_ai_has_its_own_names_and_only_x64_has_one() {
        assert_eq!(cap_avx2_file_name("windows"), "glyx_cap_ai_avx2.dll");
        assert_eq!(cap_avx2_file_name("linux"), "glyx_cap_ai_avx2.so");
        assert_eq!(cap_avx2_release_asset("windows", "x64"), "glyx_cap_ai_avx2-windows.dll");
        assert_eq!(cap_avx2_release_asset("macos", "x64"), "glyx_cap_ai_avx2-macos-x64.dylib");
        assert!(has_avx2_variant("ai", "windows", "x64"));
        assert!(has_avx2_variant("ai", "macos", "x64"));
        assert!(!has_avx2_variant("ai", "macos", "arm64"), "Apple silicon has no AVX2");
        assert!(!has_avx2_variant("audio", "windows", "x64"), "only ai has one");
        assert!(!has_avx2_variant("ai", "linux", "arm64"));
    }

    #[test]
    fn target_triples_map_to_release_os_names() {
        assert_eq!(cap_os(Some("x86_64-pc-windows-msvc")), "windows");
        assert_eq!(cap_os(Some("aarch64-apple-darwin")), "macos");
        assert_eq!(cap_os(Some("x86_64-unknown-linux-gnu")), "linux");
        assert_eq!(cap_os(Some("x86_64-apple-darwin")), "macos");
        assert_eq!(cap_arch(Some("x86_64-apple-darwin")), "x64");
        assert_eq!(cap_arch(Some("aarch64-apple-darwin")), "arm64");
        assert_eq!(cap_arch(Some("x86_64-pc-windows-msvc")), "x64");
    }

    #[test]
    fn urls_are_pinned_to_this_cli_version_or_the_mirror() {
        assert_eq!(
            cap_asset_url("glyx_cap_audio-windows.dll", "0.2.0", None),
            "https://github.com/glyx-dev/glyx/releases/download/v0.2.0/glyx_cap_audio-windows.dll",
        );
        assert_eq!(
            cap_asset_url("glyx_cap_audio-windows.dll", "0.2.0", Some("https://mirror.example/glyx/")),
            "https://mirror.example/glyx/caps/glyx_cap_audio-windows.dll",
        );
    }

    #[test]
    fn a_module_is_fetched_once_per_version() {
        let dir = std::env::temp_dir().join(format!("glyx-caps-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = "glyx_cap_audio.dll";
        assert!(!cap_is_staged(&dir, f, "0.2.0"), "nothing there");
        std::fs::write(dir.join(f), b"dll").unwrap();
        assert!(!cap_is_staged(&dir, f, "0.2.0"), "no signature");
        std::fs::write(dir.join(format!("{f}.sig")), b"sig").unwrap();
        assert!(!cap_is_staged(&dir, f, "0.2.0"), "unknown version (a local build)");
        std::fs::write(dir.join(format!("{f}.version")), "0.1.0").unwrap();
        assert!(!cap_is_staged(&dir, f, "0.2.0"), "another version: re-download");
        std::fs::write(dir.join(format!("{f}.version")), "0.2.0\n").unwrap();
        assert!(cap_is_staged(&dir, f, "0.2.0"), "this version: keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Network: the real v0.1.0 release. `cargo test -p glyx-cli -- --ignored`.
    #[test]
    #[ignore]
    fn downloads_the_real_signed_module_from_a_published_release() {
        let dir = std::env::temp_dir().join(format!("glyx-caps-net-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        download_cap_dlls(&["audio".to_string()], "windows", "x64", &dir, "0.1.0").expect("download");
        let f = cap_file_name("audio", "windows");
        assert!(std::fs::metadata(dir.join(&f)).unwrap().len() > 100_000, "a real DLL");
        assert_eq!(std::fs::metadata(dir.join(format!("{f}.sig"))).unwrap().len(), 64, "Ed25519 signature");
        assert!(cap_is_staged(&dir, &f, "0.1.0"), "so the next run doesn't re-download");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unpublished_capabilities_fail_with_a_clear_message_before_any_download() {
        let dir = std::env::temp_dir().join(format!("glyx-caps-test2-{}", std::process::id()));
        let err = download_cap_dlls(&["webview".to_string()], "windows", "x64", &dir, "0.2.0").unwrap_err();
        assert!(err.to_string().contains("isn't published"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Whether a build for this engine (glyx.config's `engine`) embeds a V8 snapshot. Only V8 restores
/// from one; QuickJS evaluates its polyfills at startup.
pub(super) fn needs_v8_snapshot(engine: &str) -> bool {
    engine != "quickjs"
}

/// Create a V8 snapshot containing ONLY stubs + polyfills.
pub(super) fn create_snapshot_for_build(project_name: &str) -> Result<PathBuf> {
    std::fs::create_dir_all("target/glyx")?;

    let polyfills_path = PathBuf::from("js/polyfills.js");
    let custom_polyfills = polyfills_path.is_file();

    let snapshot_out = std::env::current_dir()?
        .join(format!("target/glyx/{project_name}.snapshot"));

    // Everywhere but the glyx source checkout there is no snapshot toolchain. A project without
    // polyfills of its own needs only the base snapshot, which the release publishes (signed) for
    // each platform: download that instead of building one.
    if super::glyx_source_checkout().is_none() {
        if custom_polyfills {
            bail!("{}: this project has its own js/polyfills.js, which can only be snapshotted \
                   from the glyx source workspace", snapshot_blob::UNAVAILABLE_MARKER);
        }
        let Some(target) = super::release_target() else {
            bail!("{}: no prebuilt snapshot is published for this platform", snapshot_blob::UNAVAILABLE_MARKER);
        };
        let blob = snapshot_blob::fetch_base_snapshot(
            &super::glyx_dir(),
            env!("CARGO_PKG_VERSION"),
            target,
            super::tools::tools_base().as_deref(),
            &glyx_verify::CAP_PUBKEY,
            &|url, max| snapshot_blob::http_get(url, max),
        )?;
        std::fs::copy(&blob, &snapshot_out)
            .with_context(|| format!("copy {} → {}", blob.display(), snapshot_out.display()))?;
        if let Ok(meta) = std::fs::metadata(&snapshot_out) {
            println!("✓ V8 snapshot (prebuilt): {} ({} KB)", snapshot_out.display(), meta.len() / 1024);
        }
        return Ok(snapshot_out);
    }

    let snapshot_bin = find_or_build_snapshot_binary()?;

    println!("Creating V8 snapshot (stubs + polyfills)...");
    let status = if custom_polyfills {
        let empty_js = PathBuf::from("target/glyx/empty.js");
        std::fs::write(&empty_js, "// not snapshotted — eval'd at runtime\n")?;
        Command::new(&snapshot_bin)
            .args([
                polyfills_path.as_os_str(),
                empty_js.as_os_str(),
                empty_js.as_os_str(),
                snapshot_out.as_os_str(),
            ])
            .status()
    } else {
        // The same inputs the released base snapshot is made from.
        Command::new(&snapshot_bin).arg("--base").arg(&snapshot_out).status()
    }
    .context("Failed to run glyx-snapshot")?;

    if !status.success() { bail!("glyx-snapshot failed"); }

    if let Ok(meta) = std::fs::metadata(&snapshot_out) {
        println!("✓ V8 snapshot: {} ({} KB)", snapshot_out.display(), meta.len() / 1024);
    }
    Ok(snapshot_out)
}

pub(super) fn find_or_build_snapshot_binary() -> Result<PathBuf> {
    let glyx_home = glyx_home()?;
    let bin_name = if cfg!(target_os = "windows") { "glyx-snapshot.exe" } else { "glyx-snapshot" };

    for profile in &["release", "debug"] {
        let path = glyx_home.join("target").join(profile).join(bin_name);
        if path.exists() { return Ok(path); }
    }

    println!("Building glyx-snapshot (first run only)...");
    let status = Command::new("cargo")
        .args(["build", "-p", "glyx-snapshot", "--release"])
        .current_dir(&glyx_home)
        .status()
        .context("Failed to build glyx-snapshot")?;

    if !status.success() {
        bail!("Failed to build glyx-snapshot; run `cargo build -p glyx-snapshot --release` manually");
    }

    let path = glyx_home.join("target/release").join(bin_name);
    if path.exists() { return Ok(path); }
    bail!("glyx-snapshot binary not found after build at {}", path.display())
}

#[cfg(test)]
mod trailer_tests {
    use super::*;

    #[test]
    fn a_trailer_comes_back_whole_with_and_without_icu_data() {
        let exe = std::env::temp_dir().join(format!("glyx-trailer-{}", std::process::id()));
        for icu in [&b""[..], b"icu data"] {
            std::fs::write(&exe, b"the runner").unwrap();
            let payload = TrailerBytes { icu: icu.to_vec(), snapshot: b"snap".to_vec(), js: b"js".to_vec(), config: b"{}".to_vec(), flags: 1 };
            write_trailer(&exe, &payload).unwrap();
            assert_eq!(embedded_icu_len(&exe) as usize, icu.len());

            let back = strip_trailer(&exe).unwrap().unwrap();
            assert_eq!((&back.icu, &back.snapshot, &back.js, &back.config, back.flags), (&payload.icu, &payload.snapshot, &payload.js, &payload.config, 1));
            // The padding before the ICU data stays behind; it is not part of anything.
            let left = std::fs::read(&exe).unwrap();
            assert!(left.starts_with(b"the runner") && left.len() == if icu.is_empty() { 10 } else { 16 });
            assert_eq!(embedded_icu_len(&exe), 0);
        }
        let _ = std::fs::remove_file(&exe);
    }

    #[test]
    fn only_an_app_with_the_updater_on_updates_itself() {
        assert!(updates_itself(br#"{"capabilities":{"updater":true}}"#));
        assert!(!updates_itself(br#"{"capabilities":{"updater":false}}"#));
        assert!(!updates_itself(br#"{"updater":{"owner":"o"}}"#));
    }
}
