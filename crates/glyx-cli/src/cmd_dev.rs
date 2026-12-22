use anyhow::{Context, Result};
use std::path::PathBuf;
use std::process::Command;

use super::{
    read_project_name, read_dev_config, read_dev_inspect_port,
    is_native_project, find_or_build_runner, resolve_config_json,
    read_engine_from_config, pm,
};

/// Where `glyx dev --devtools` asks the app to write its GDP address and token.
pub(super) const DEVTOOLS_FILE: &str = "target/glyx/devtools.json";

/// Pass `--devtools` through to the app: port, and an absolute discovery path
/// (the app may change its working directory).
fn apply_devtools_env(cmd: &mut Command, port: Option<u16>) {
    if let Some(port) = port {
        cmd.env("GLYX_DEVTOOLS_PORT", port.to_string());
        let file = std::env::current_dir().map(|d| d.join(DEVTOOLS_FILE))
            .unwrap_or_else(|_| PathBuf::from(DEVTOOLS_FILE));
        cmd.env("GLYX_DEVTOOLS_FILE", file);
        if let Some(n) = super::read_devtools_auto_id_cache_threshold() {
            cmd.env("GLYX_DEVTOOLS_AUTOID_CACHE_THRESHOLD", n.to_string());
        }
    }
}

/// The app has exited: its discovery file would only mislead DevTools.
fn forget_devtools_file(devtools: Option<u16>) {
    if devtools.is_some() {
        if let Ok(dir) = std::env::current_dir() { let _ = std::fs::remove_file(dir.join(DEVTOOLS_FILE)); }
    }
}

pub(super) fn cmd_dev(inspect: Option<u16>, devtools: Option<u16>, open: bool, p: pm::Pm, icupkg: Option<PathBuf>) -> Result<()> {
    // `--devtools`: a DevTools UI server for the lifetime of this command, with its link printed (it attaches to this
    // app once the app writes its discovery file). `--open` also opens it in the browser.
    let _devtools_ui = if devtools.is_some() {
        let ui = super::cmd_inspect::DevtoolsUi::start(None)?;
        let app = std::env::current_dir().map(|d| d.join(DEVTOOLS_FILE)).unwrap_or_else(|_| PathBuf::from(DEVTOOLS_FILE));
        let url = ui.url(Some(&app));
        println!("[glyx] DevTools: {url}");
        if open { super::cmd_inspect::open_url(&url); }
        Some(ui)
    } else {
        None
    };

    let project_name = read_project_name()
        .context("Run `glyx dev` from the project root (where glyx.config.ts or package.json lives)")?;

    // Resolve config once in the CLI (with full PM detection) and pass it to
    // the runner via env var so the runner never needs to re-run bun/npm itself.
    let config_json = match resolve_config_json() {
        Ok(json) => json,
        Err(e) => {
            eprintln!("[glyx] warning: could not resolve glyx.config.ts: {e}");
            eprintln!("[glyx] hint: make sure dependencies are installed and glyx.config.ts is valid.");
            String::new()
        }
    };

    let cfg = read_dev_config();
    if let Some((entry, output)) = &cfg {
        println!("Building JS: {} → {}", entry, output);
        // With DevTools, React's development build (profiling, warnings).
        let react = if devtools.is_some() { pm::ReactBuild::Development } else { pm::ReactBuild::Production };
        pm::js_bundle_with_react(p, entry, output, /*minify=*/false, pm::SourceMap::Inline, /*strip_test_ids=*/false, react)
            .context("Initial JS build failed")?;
        println!("✓ JS built");
    } else if config_json.is_empty() {
        eprintln!("[glyx] warning: no dev.entry found — JS bundle will not be built.");
        eprintln!("[glyx] hint: check that glyx.config.ts has a `dev` section with `entry` and `output`.");
    }

    // --inspect flag takes priority; fall back to dev.inspect from config.
    let inspect = inspect.or_else(read_dev_inspect_port);

    if let Some(port) = inspect {
        println!("Starting dev server for '{project_name}' (hot reload + CDP inspector on :{port})...");
        println!("  Open chrome://inspect and add 127.0.0.1:{port} under Discover network targets.");
    } else {
        println!("Starting dev server for '{project_name}' (hot reload active)...");
    }
    if let Some(port) = devtools {
        println!("  Glyx DevTools Protocol on ws://127.0.0.1:{port}/ (address + token: {DEVTOOLS_FILE})");
    }

    let engine = read_engine_from_config();

    if is_native_project() {
        // Native project: custom Rust extensions compiled in — use cargo run
        // Place icudtl.dat (trimmed to the app's locales, or whole if trimming fails) next to the debug binary so the app
        // (which builds without the embedded ICU data) can load it.
        // `cargo run` builds into the workspace's own target directory, not this project's, so the app is pointed at the
        // file with GLYX_ICU_DATA rather than relying on it sitting next to the executable.
        let dbg_dir = std::path::PathBuf::from("target/debug");
        let icu_dat = match super::icu_trim::trim_icu_for_app(&project_name, &dbg_dir, icupkg.clone()) {
            Ok(Some(dat)) => Some(std::env::current_dir().map(|d| d.join(&dat)).unwrap_or(dat)),
            Ok(None) => None,
            Err(e) => { log::warn!("no ICU data, so Intl and toLocaleString() will not work: {e:#}"); None }
        };

        // Native project: custom Rust extensions compiled in — use cargo run.
        // Explicit --features (not the project's own Cargo.toml default) so
        // glyx.config's "engine" is honored even though the example crates'
        // own defaults are all v8.
        let media_dir = super::prepare_media_for_dev();
        let mut cmd = Command::new("cargo");
        cmd.args(["run", "-p", &project_name, "--no-default-features", "--features", &format!("dev,{engine}")])
            .env("RUST_LOG", std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()))
            .env("GLYX_CONFIG_JSON", &config_json)
            .env("GLYX_MEDIA_SKIP_VERIFY", "1");
        if let Some(dat) = &icu_dat { cmd.env("GLYX_ICU_DATA", dat); }
        if let Some(dir) = &media_dir { cmd.env("GLYX_MEDIA_DIR", dir); }
        if let Some(port) = inspect {
            cmd.env("GLYX_INSPECT_PORT", port.to_string());
        }
        apply_devtools_env(&mut cmd, devtools);
        let status = cmd.status().context("Failed to run `cargo run`; is Rust installed?")?;
        forget_devtools_file(devtools);
        std::process::exit(status.code().unwrap_or(1));
    } else {
        // JS-only project: spawn the prebuilt glyx-runner (dev build with hot-reload)
        let runner = find_or_build_runner(true, &engine)
            .context("Could not find or build glyx-runner. Run `glyx runtime build`.")?;
        log::info!("Using runner: {}", runner.display());

        // JS-only apps share one cached runner binary, so capability DLLs
        // (audio/ai/camera/gamepad/hid) and the media DLL (FFmpeg) must be
        // staged beside it for cap_loader::load_caps() to find them at startup.
        // Modules built from the glyx source are unsigned, so only then is
        // Ed25519 verification skipped; downloaded release modules are
        // signed and verified normally.
        let mut skip_cap_verify = false;
        if let Some(runner_dir) = runner.parent() {
            let caps = super::read_capabilities_from_config();
            if !caps.is_empty() {
                match super::cmd_build::stage_cap_dlls(&caps, None, runner_dir) {
                    Ok(super::cmd_build::CapSource::BuiltLocally) => { skip_cap_verify = true; }
                    Ok(super::cmd_build::CapSource::DownloadedSigned) => {}
                    Err(e) => log::warn!("[glyx] capability module staging failed: {e:#}"),
                }
            }
            if let Err(e) = super::copy_media_dll_if_needed(runner_dir) {
                log::warn!("[glyx] media DLL staging skipped: {e}");
            }
        }

        let mut cmd = Command::new(&runner);
        // The media library built from the checkout's sources, when there is one (see `prepare_media_for_dev`).
        if let Some(dir) = super::prepare_media_for_dev() { cmd.env("GLYX_MEDIA_DIR", dir); }
        if skip_cap_verify {
            cmd.env("GLYX_UNSAFE_SKIP_CAP_VERIFY", "1");
        }
        // Point the (shared) runner at this app's trimmed ICU data.
        let icu_dir = std::path::PathBuf::from("target/glyx/icu");
        match super::icu_trim::trim_icu_for_app(&project_name, &icu_dir, icupkg.clone()) {
            Ok(Some(dat)) => { cmd.env("GLYX_ICU_DATA", &dat); }
            Ok(None)      => {}
            Err(e)  => log::warn!("no ICU data, so Intl and toLocaleString() will not work: {e:#}"),
        }
        // Suppress noisy symphonia probe warnings (emitted when probing MKV/other
        // containers if the matching demuxer feature isn't compiled in).
        let rust_log = std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into());
        let rust_log = if rust_log.contains("symphonia") { rust_log }
                       else { format!("{rust_log},symphonia_bundle_mp3=off,symphonia_codec_aac=off") };
        cmd.env("RUST_LOG", rust_log)
           .env("GLYX_CONFIG_JSON", &config_json)
           .env("GLYX_MEDIA_SKIP_VERIFY", "1");
        if let Some(port) = inspect {
            cmd.env("GLYX_INSPECT_PORT", port.to_string());
        }
        apply_devtools_env(&mut cmd, devtools);
        let status = cmd.status()
            .with_context(|| format!("Failed to launch {}", runner.display()))?;
        forget_devtools_file(devtools);
        std::process::exit(status.code().unwrap_or(1));
    }
}
