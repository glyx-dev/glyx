//! glyx-sysapi — system / OS API helpers for Glyx.
//!
//! Provides stateless query functions for battery status, system info,
//! storage drives, a sleep-prevention guard, and OS credential store access.
//!
//! Gamepad and global-shortcut state (which require long-lived objects) live
//! directly in `glyx-runtime`'s `AsyncState` for simplicity.

pub mod credentials;
pub use credentials::{credentials_set, credentials_get, credentials_delete};

pub mod camera;
pub mod microphone;

// ── Battery ───────────────────────────────────────────────────────────────────

pub struct BatteryStatus {
    /// Charge level 0.0–1.0.
    pub level:               f32,
    pub charging:            bool,
    /// Estimated seconds until empty/full. `None` if unknown.
    pub time_remaining_secs: Option<u64>,
}

/// Query the primary battery status.  Returns `None` if no battery is detected
/// or the platform driver fails.
pub fn battery_status() -> Option<BatteryStatus> {
    let manager  = battery::Manager::new().ok()?;
    let battery  = manager.batteries().ok()?.next()?.ok()?;
    let level    = battery.state_of_charge().value;
    let charging = battery.state() == battery::State::Charging;
    let time_remaining_secs = if charging {
        battery.time_to_full().map(|t| t.value as u64)
    } else {
        battery.time_to_empty().map(|t| t.value as u64)
    };
    Some(BatteryStatus { level, charging, time_remaining_secs })
}

// ── System info ───────────────────────────────────────────────────────────────

pub struct SystemInfo {
    pub cpu_name:        String,
    pub cpu_cores:       usize,
    pub memory_total_mb: u64,
    pub memory_used_mb:  u64,
    pub os_name:         String,
    pub os_version:      String,
}

pub fn system_info() -> SystemInfo {
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
    // Refresh ONLY cpu + memory.  `new_all()`/`refresh_all()` enumerates every
    // process on the machine (cmdlines, memory maps, …) — tens of MB of
    // allocations per call, and apps poll this API on timers.
    let sys = System::new_with_specifics(
        RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::everything())
            .with_memory(MemoryRefreshKind::everything()),
    );
    SystemInfo {
        cpu_name:        sys.cpus().first().map(|c| c.brand().to_string()).unwrap_or_default(),
        cpu_cores:       sys.cpus().len(),
        memory_total_mb: sys.total_memory() / (1024 * 1024),
        memory_used_mb:  sys.used_memory()  / (1024 * 1024),
        os_name:         System::name().unwrap_or_else(|| "Unknown".into()),
        os_version:      System::os_version().unwrap_or_else(|| "Unknown".into()),
    }
}

// ── Storage ───────────────────────────────────────────────────────────────────

pub struct DriveInfo {
    pub name:            String,
    pub mount_point:     String,
    pub total_bytes:     u64,
    pub available_bytes: u64,
}

pub fn storage_drives() -> Vec<DriveInfo> {
    use sysinfo::Disks;
    Disks::new_with_refreshed_list()
        .iter()
        .map(|d| DriveInfo {
            name:            d.name().to_string_lossy().into_owned(),
            mount_point:     d.mount_point().to_string_lossy().into_owned(),
            total_bytes:     d.total_space(),
            available_bytes: d.available_space(),
        })
        .collect()
}

// ── Appearance (dark / light mode) ────────────────────────────────────────────

/// Returns `"dark"`, `"light"`, or `"unknown"`.
///
/// Reads the OS-level preference synchronously:
/// - Windows: `HKCU\...\Themes\Personalize\AppsUseLightTheme` registry value.
/// - macOS:   `NSUserDefaults` via `CFPreferences`.
/// - Linux:   the XDG desktop portal, else the desktop's own setting (see `linux_theme`).
pub fn dark_mode() -> &'static str {
    match dark_light::detect() {
        Ok(dark_light::Mode::Dark)  => "dark",
        Ok(dark_light::Mode::Light) => "light",
        // The portal has no preference, or there is none to ask.
        #[cfg(target_os = "linux")]
        _ => linux_theme::detect(),
        #[cfg(not(target_os = "linux"))]
        _ => "unknown",
    }
}

/// The desktop's own theme setting, for when the portal does not say. `dark-light` asks it with a call that portals before 1.17 do not
/// have (Ubuntu 22.04 ships 1.14), and GNOME's portal answers "no preference" for its light theme.
#[cfg(target_os = "linux")]
mod linux_theme {
    pub fn detect() -> &'static str {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
        if desktop.contains("kde") {
            let user = std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".config/kdeglobals"));
            return user.into_iter().chain([std::path::PathBuf::from("/etc/xdg/kdeglobals")])
                .filter_map(|p| std::fs::read_to_string(p).ok())
                .find_map(|config| kde(&config))
                .unwrap_or("unknown");
        }
        let schema = if desktop.contains("cinnamon") { "org.cinnamon.desktop.interface" }
            else if desktop.contains("mate") { "org.mate.interface" }
            else if ["gnome", "unity"].iter().any(|d| desktop.contains(d)) { "org.gnome.desktop.interface" }
            else { return "unknown" };
        gtk(setting(schema, "color-scheme").as_deref(), setting(schema, "gtk-theme").as_deref())
    }

    fn setting(schema: &str, key: &str) -> Option<String> {
        let out = std::process::Command::new("gsettings").args(["get", schema, key]).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).to_lowercase())
    }

    /// `color-scheme` says `prefer-dark` or `prefer-light`; older desktops only name the theme (`Yaru-dark`).
    pub(super) fn gtk(color_scheme: Option<&str>, theme: Option<&str>) -> &'static str {
        match (color_scheme, theme) {
            (Some(s), _) if s.contains("dark")  => "dark",
            (Some(s), _) if s.contains("light") => "light",
            (_, Some(t)) if t.contains("dark")  => "dark",
            (None, None) => "unknown",
            _ => "light",
        }
    }

    /// The window background in `[Colors:Window]`, `BackgroundNormal=r,g,b`.
    pub(super) fn kde(config: &str) -> Option<&'static str> {
        let value = config.lines().map(str::trim)
            .skip_while(|l| *l != "[Colors:Window]").skip(1)
            .take_while(|l| !l.starts_with('['))
            .find_map(|l| l.strip_prefix("BackgroundNormal="))?;
        let rgb: Vec<u32> = value.split(',').filter_map(|c| c.trim().parse().ok()).collect();
        let [r, g, b] = rgb[..] else { return None };
        Some(if r * 299 + g * 587 + b * 114 < 128_000 { "dark" } else { "light" })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_theme_tests {
    use super::linux_theme::{gtk, kde};

    #[test]
    fn gtk_prefers_the_color_scheme_and_falls_back_to_the_theme_name() {
        assert_eq!(gtk(Some("'prefer-dark'\n"), Some("'yaru'\n")), "dark");
        assert_eq!(gtk(Some("'prefer-light'\n"), Some("'yaru-dark'\n")), "light");
        assert_eq!(gtk(Some("'default'\n"), Some("'yaru'\n")), "light");
        assert_eq!(gtk(None, Some("'mint-y-dark'\n")), "dark");
        assert_eq!(gtk(None, None), "unknown");
    }

    #[test]
    fn kde_reads_the_window_background_only() {
        let dark = "[Colors:View]\nBackgroundNormal=255,255,255\n\n[Colors:Window]\nBackgroundAlternate=1,2,3\nBackgroundNormal=42,46,50\n";
        assert_eq!(kde(dark), Some("dark"));
        assert_eq!(kde("[Colors:Window]\nBackgroundNormal=239,240,241\n"), Some("light"));
        assert_eq!(kde("[Colors:Window]\nForegroundNormal=1,1,1\n[Colors:X]\nBackgroundNormal=0,0,0\n"), None);
        assert_eq!(kde(""), None);
    }
}

// ── Battery saver ─────────────────────────────────────────────────────────────

/// Returns `true` if the OS battery-saver / power-saver mode is active.
///
/// - Windows: `GetSystemPowerStatus().SystemStatusFlag & 1` (no extra crate —
///   raw Win32 FFI; one kernel call, ~1 µs).
/// - macOS/Linux: returns `false` until native support is added.
pub fn battery_saver_active() -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::mem;
        // SYSTEM_POWER_STATUS layout (winbase.h)
        #[repr(C)]
        struct SystemPowerStatus {
            ac_line_status:       u8,
            battery_flag:         u8,
            battery_life_percent: u8,
            system_status_flag:   u8,  // bit 0 = battery saver active
            battery_life_time:    u32,
            battery_full_life_time: u32,
        }
        extern "system" {
            fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
        }
        let mut status: SystemPowerStatus = unsafe { mem::zeroed() };
        unsafe { GetSystemPowerStatus(&mut status) != 0 && status.system_status_flag & 1 != 0 }
    }
    #[cfg(not(target_os = "windows"))]
    { false }
}

// ── Sleep prevention ──────────────────────────────────────────────────────────

/// Opaque handle that keeps system sleep prevention active.
/// Dropping it releases the lock.
pub struct SleepGuard(pub keepawake::KeepAwake);

/// Prevent the system from sleeping while the returned `SleepGuard` is alive.
/// Returns `None` if the platform does not support sleep prevention or it fails.
pub fn prevent_sleep(reason: &str) -> Option<SleepGuard> {
    keepawake::Builder::default()
        .display(false)
        .idle(true)
        .sleep(true)
        .reason(reason)
        .create()
        .ok()
        .map(SleepGuard)
}
