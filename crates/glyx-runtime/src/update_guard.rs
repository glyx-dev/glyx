//! The update safety net: an update that does not start is undone.
//!
//! A signed update can still be a bad one: a bundle that throws on start, a binary that crashes before its first window. Without this an app
//! whose update crashes stays crashed, because every launch loads the same bad update again. The guard counts launches of an update that
//! has not yet proved itself, and after [`MAX_ATTEMPTS`] unconfirmed launches gives it up: the staged JavaScript is deleted (the app
//! runs its embedded bundle again) and the previous binary is put back. The bad update is remembered, so it is not applied again.
//!
//! What counts as "proved itself": the app's JavaScript ran without an error and the process was still alive [`HEALTHY_AFTER`] later
//! ([`confirm_healthy_soon`]). A crash, a hang that ends in the user killing the process, or an error in the first evaluation all leave the
//! update unconfirmed. An app that crashes a minute later is not caught: this is a guard for updates that do not start.
//!
//! State is one small JSON file beside the staged update (`~/.glyx/updates/<app>/state.json`), written atomically. A missing or damaged
//! file means no update is on trial, so a fresh install, a dev run and a corrupt file all behave as before. An app that never updates
//! never reads more than that one path.
//!
//! The decisions are plain functions on [`State`], tested without a window or an executable; the functions that touch the disk and the
//! running process are thin wrappers. Binary rollback in particular has not been tried on a real replaced executable on every platform.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Launches of an unconfirmed update allowed before it is given up. The first launch is attempt 1; with 2, a third launch rolls back.
pub const MAX_ATTEMPTS: u32 = 2;

/// How long the app must run after its JavaScript evaluated cleanly before the update counts as good.
pub const HEALTHY_AFTER: Duration = Duration::from_secs(8);

/// What kind of update is on trial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A staged JavaScript bundle (`pending.js`), run by the same runner.
    Js,
    /// A replaced executable.
    Binary,
}

/// One update on trial: what it is, how many launches it has had, and whether it has proved itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Slot {
    /// A bundle's content id (see [`bundle_id`]) or a binary's version.
    pub id: Option<String>,
    pub attempts: u32,
    pub confirmed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct State {
    #[serde(default)]
    pub js: Slot,
    #[serde(default)]
    pub binary: Slot,
    /// Where the executable that was replaced was kept, so it can be put back.
    #[serde(default)]
    pub previous_binary: Option<String>,
    /// Updates that failed on this machine (bundle ids, binary versions), never applied again.
    #[serde(default)]
    pub bad: Vec<String>,
}

/// What to do with an update at the start of a launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Run it (this launch is counted if the update is unconfirmed).
    Use,
    /// It has not started in [`MAX_ATTEMPTS`] launches: do not run it, and undo it.
    GiveUp { id: String },
    /// It failed before and is still staged: do not run it.
    Refuse { id: String },
}

impl State {
    fn slot(&mut self, kind: Kind) -> &mut Slot {
        match kind {
            Kind::Js => &mut self.js,
            Kind::Binary => &mut self.binary,
        }
    }

    /// Whether an update with this id failed here before.
    pub fn is_bad(&self, id: &str) -> bool {
        self.bad.iter().any(|b| b == id)
    }

    /// An update was applied (a binary replaced) or is about to run for the first time (a bundle seen at launch): start counting from zero.
    /// A different id from the one on trial replaces it; the same id changes nothing, so a launch does not reset its own count.
    pub fn stage(&mut self, kind: Kind, id: &str) {
        let slot = self.slot(kind);
        if slot.id.as_deref() != Some(id) {
            *slot = Slot { id: Some(id.to_string()), attempts: 0, confirmed: false };
        }
    }

    /// Start of a launch with update `id` of `kind`: decide, and count the launch.
    pub fn begin_launch(&mut self, kind: Kind, id: &str) -> Verdict {
        if self.is_bad(id) {
            return Verdict::Refuse { id: id.to_string() };
        }
        self.stage(kind, id);
        let slot = self.slot(kind);
        if slot.confirmed {
            return Verdict::Use;
        }
        if slot.attempts >= MAX_ATTEMPTS {
            return Verdict::GiveUp { id: id.to_string() };
        }
        slot.attempts += 1;
        Verdict::Use
    }

    /// The update proved itself: it is the app now, and a later failure is not its fault.
    pub fn confirm(&mut self, kind: Kind) {
        let slot = self.slot(kind);
        if slot.id.is_some() {
            slot.confirmed = true;
            slot.attempts = 0;
        }
    }

    /// Give an update up: remember it as bad and clear its slot.
    pub fn give_up(&mut self, kind: Kind, id: &str) {
        if !self.is_bad(id) {
            self.bad.push(id.to_string());
        }
        // Not unbounded: a machine that is offered a broken update every day should not grow a file forever.
        if self.bad.len() > 32 {
            self.bad.drain(..self.bad.len() - 32);
        }
        *self.slot(kind) = Slot::default();
        if kind == Kind::Binary {
            self.previous_binary = None;
        }
    }

    /// Whether some update is on trial and not yet confirmed.
    pub fn has_unconfirmed(&self) -> bool {
        (self.js.id.is_some() && !self.js.confirmed) || (self.binary.id.is_some() && !self.binary.confirmed)
    }
}

/// A version as the guard compares it: the release tag `v1.3.0` and the config's `1.3.0` are the same version.
pub fn normalize_version(version: &str) -> String {
    version.trim().trim_start_matches(['v', 'V']).to_string()
}

/// An identity for a bundle: a hash of its bytes (FNV-1a, 64 bits). It tells one bundle from another and is not a security check (the
/// signature is); a fixed, dependency-free function keeps the id the same in every build.
pub fn bundle_id(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("js-{h:016x}")
}

// ── The file ──────────────────────────────────────────────────────────────────

const FILE: &str = "state.json";

/// `~/.glyx/updates/<exe stem>/`, where `pending.js` is staged and the state lives.
pub fn updates_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let stem = exe.file_stem()?.to_string_lossy().into_owned();
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).ok()?;
    Some(PathBuf::from(home).join(".glyx").join("updates").join(stem))
}

/// The state in `dir`; a missing or damaged file is an empty state (nothing on trial).
pub fn load(dir: &Path) -> State {
    std::fs::read_to_string(dir.join(FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Write the state: to a temporary file, then renamed over the old one, so a crash during the write leaves the old state, not half a file.
pub fn save(dir: &Path, state: &State) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, dir.join(FILE))
}

// ── Staged JavaScript ─────────────────────────────────────────────────────────

/// What the runner does with a verified `pending.js` found at launch.
#[derive(Debug, PartialEq, Eq)]
pub enum JsLaunch {
    /// Run the staged bundle.
    Run,
    /// Do not run it: delete `pending.js` and its signature; the embedded bundle runs. `reason` is for the log.
    Discard { reason: String },
}

/// Decide, at launch, about a staged bundle whose signature has verified (`bytes` is exactly what was verified and will run). Counts the
/// launch and writes the state before the bundle runs, so a crash is counted.
pub fn js_launch(dir: &Path, bytes: &[u8]) -> JsLaunch {
    let id = bundle_id(bytes);
    let mut state = load(dir);
    let verdict = state.begin_launch(Kind::Js, &id);
    let out = match &verdict {
        Verdict::Use => JsLaunch::Run,
        Verdict::Refuse { .. } => JsLaunch::Discard { reason: "this update failed on this machine before".to_string() },
        Verdict::GiveUp { .. } => JsLaunch::Discard {
            reason: format!("it did not start in {MAX_ATTEMPTS} launches (an error in its JavaScript, or a crash), so it is rolled back"),
        },
    };
    if let Verdict::GiveUp { id } = &verdict {
        state.give_up(Kind::Js, id);
    }
    if let Err(e) = save(dir, &state) {
        log::warn!("[updater] could not write {FILE}: {e}");
    }
    out
}

/// Whether a bundle just downloaded is one that failed here before (the updater refuses it without staging it again).
pub fn js_is_known_bad(dir: &Path, bytes: &[u8]) -> bool {
    load(dir).is_bad(&bundle_id(bytes))
}

// ── Binary ────────────────────────────────────────────────────────────────────

/// Called by the updater just before it replaces the running executable: keep a copy of the current one in `dir` and start `version`'s
/// trial. Answers where the copy is. An error means no rollback will be possible for this update; the caller decides whether to go on.
pub fn keep_previous_binary(dir: &Path, exe: &Path, version: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "previous-binary".to_string());
    let kept = dir.join(format!("previous-{name}"));
    std::fs::copy(exe, &kept)?;
    let mut state = load(dir);
    state.stage(Kind::Binary, &normalize_version(version));
    state.previous_binary = Some(kept.to_string_lossy().into_owned());
    save(dir, &state)?;
    Ok(kept)
}

/// What the starting executable does about its own update.
#[derive(Debug, PartialEq, Eq)]
pub enum BinaryLaunch {
    /// Nothing is on trial for this version, or it has proved itself, or this launch is being counted.
    Continue,
    /// This version did not start in time: put `previous` back over the executable and start that instead.
    Restore { previous: PathBuf, version: String },
}

/// At the very start of a launch of version `running`. Counts the launch of an update on trial. A version that is not the one on trial
/// (a manual install, a later update) is left alone.
pub fn binary_launch(dir: &Path, running: &str) -> BinaryLaunch {
    let running = &normalize_version(running);
    let mut state = load(dir);
    if state.binary.id.as_deref() != Some(running) || state.binary.confirmed {
        return BinaryLaunch::Continue;
    }
    match state.begin_launch(Kind::Binary, running) {
        Verdict::Use => {
            if let Err(e) = save(dir, &state) {
                log::warn!("[updater] could not write {FILE}: {e}");
            }
            BinaryLaunch::Continue
        }
        Verdict::Refuse { .. } => BinaryLaunch::Continue,
        Verdict::GiveUp { id } => {
            let previous = state.previous_binary.clone().map(PathBuf::from).filter(|p| p.is_file());
            state.give_up(Kind::Binary, &id);
            if let Err(e) = save(dir, &state) {
                log::warn!("[updater] could not write {FILE}: {e}");
            }
            match previous {
                Some(previous) => BinaryLaunch::Restore { previous, version: id },
                // Nothing to go back to: the failure is recorded, and this one keeps running.
                None => BinaryLaunch::Continue,
            }
        }
    }
}

/// Put `previous` in the place of the running executable `exe` and start it with the same arguments, then the caller exits. The running file
/// is renamed out of the way first (a running executable can be renamed on Windows but not overwritten), and moved back if the copy fails.
pub fn restore_binary(exe: &Path, previous: &Path) -> std::io::Result<()> {
    let mut failed_name = exe.as_os_str().to_owned();
    failed_name.push(".failed");
    let failed = PathBuf::from(failed_name);
    let _ = std::fs::remove_file(&failed);
    std::fs::rename(exe, &failed)?;
    if let Err(e) = std::fs::copy(previous, exe) {
        let _ = std::fs::rename(&failed, exe);
        return Err(e);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(exe, std::fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

// ── Confirming ────────────────────────────────────────────────────────────────

/// Mark whatever is on trial as good now (what the timer below calls).
pub fn confirm_healthy(dir: &Path) {
    let mut state = load(dir);
    if !state.has_unconfirmed() {
        return;
    }
    state.confirm(Kind::Js);
    state.confirm(Kind::Binary);
    // The kept copy of the old executable has done its job.
    if let Some(prev) = state.previous_binary.take() {
        let _ = std::fs::remove_file(prev);
    }
    match save(dir, &state) {
        Ok(()) => log::info!("[updater] the update ran healthy for {} s: confirmed", HEALTHY_AFTER.as_secs()),
        Err(e) => log::warn!("[updater] could not write {FILE}: {e}"),
    }
}

/// After the app's JavaScript evaluated without an error, confirm any update on trial once the process has stayed up for
/// [`HEALTHY_AFTER`]. Starts no thread when nothing is on trial, which is every launch of an app that is not mid-update.
pub fn confirm_healthy_soon() {
    let Some(dir) = updates_dir() else { return };
    if !load(&dir).has_unconfirmed() {
        return;
    }
    let spawned = std::thread::Builder::new().name("glyx-update-confirm".into()).spawn(move || {
        std::thread::sleep(HEALTHY_AFTER);
        confirm_healthy(&dir);
    });
    if let Err(e) = spawned {
        log::warn!("[updater] could not start the confirmation timer: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("glyx-guard-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_new_update_runs_for_two_launches_and_is_given_up_on_the_third() {
        let mut s = State::default();
        assert_eq!(s.begin_launch(Kind::Js, "js-a"), Verdict::Use);
        assert_eq!(s.js.attempts, 1);
        assert_eq!(s.begin_launch(Kind::Js, "js-a"), Verdict::Use);
        assert_eq!(s.begin_launch(Kind::Js, "js-a"), Verdict::GiveUp { id: "js-a".into() });
    }

    #[test]
    fn a_confirmed_update_is_not_counted_and_never_given_up() {
        let mut s = State::default();
        s.begin_launch(Kind::Js, "js-a");
        s.confirm(Kind::Js);
        for _ in 0..10 {
            assert_eq!(s.begin_launch(Kind::Js, "js-a"), Verdict::Use);
        }
        assert_eq!(s.js.attempts, 0);
    }

    #[test]
    fn giving_up_remembers_the_update_and_refuses_it_afterwards() {
        let mut s = State::default();
        s.begin_launch(Kind::Js, "js-a");
        s.give_up(Kind::Js, "js-a");
        assert!(s.is_bad("js-a"));
        assert_eq!(s.js, Slot::default());
        assert_eq!(s.begin_launch(Kind::Js, "js-a"), Verdict::Refuse { id: "js-a".into() });
        // A different (fixed) update is a fresh trial.
        assert_eq!(s.begin_launch(Kind::Js, "js-b"), Verdict::Use);
        assert_eq!(s.js.attempts, 1);
    }

    #[test]
    fn a_new_update_replaces_the_one_on_trial_and_resets_the_count() {
        let mut s = State::default();
        s.begin_launch(Kind::Js, "js-a");
        s.begin_launch(Kind::Js, "js-a");
        assert_eq!(s.begin_launch(Kind::Js, "js-b"), Verdict::Use);
        assert_eq!((s.js.id.as_deref(), s.js.attempts), (Some("js-b"), 1));
    }

    #[test]
    fn the_bad_list_is_bounded() {
        let mut s = State::default();
        for i in 0..100 {
            s.give_up(Kind::Js, &format!("js-{i}"));
        }
        assert_eq!(s.bad.len(), 32);
        assert!(s.is_bad("js-99"));
        assert!(!s.is_bad("js-0"), "the oldest went first");
    }

    #[test]
    fn the_same_bytes_have_the_same_id_and_different_bytes_do_not() {
        assert_eq!(bundle_id(b"console.log(1)"), bundle_id(b"console.log(1)"));
        assert_ne!(bundle_id(b"console.log(1)"), bundle_id(b"console.log(2)"));
        assert!(bundle_id(b"").starts_with("js-"));
    }

    #[test]
    fn the_state_survives_a_write_and_a_missing_or_damaged_file_is_empty() {
        let d = dir("file");
        assert_eq!(load(&d), State::default());
        let mut s = State::default();
        s.begin_launch(Kind::Js, "js-a");
        s.bad.push("js-x".into());
        save(&d, &s).unwrap();
        assert_eq!(load(&d), s);
        assert!(!d.join("state.json.tmp").exists(), "the temporary file is gone");
        std::fs::write(d.join("state.json"), b"{ not json").unwrap();
        assert_eq!(load(&d), State::default());
        // An older or newer file with fields missing still loads.
        std::fs::write(d.join("state.json"), br#"{"bad":["js-y"]}"#).unwrap();
        assert_eq!(load(&d).bad, vec!["js-y".to_string()]);
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn a_staged_bundle_that_never_confirms_is_discarded_on_the_third_launch() {
        let d = dir("js");
        let bundle = b"throw new Error('boom')";
        assert_eq!(js_launch(&d, bundle), JsLaunch::Run);
        assert_eq!(js_launch(&d, bundle), JsLaunch::Run);
        match js_launch(&d, bundle) {
            JsLaunch::Discard { reason } => assert!(reason.contains("rolled back"), "{reason}"),
            other => panic!("expected a rollback, got {other:?}"),
        }
        // It is remembered: the same bundle staged again is refused at once, and a different one gets its trial.
        assert!(js_is_known_bad(&d, bundle));
        assert!(matches!(js_launch(&d, bundle), JsLaunch::Discard { .. }));
        assert_eq!(js_launch(&d, b"fixed"), JsLaunch::Run);
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn a_staged_bundle_that_confirms_is_kept_for_good() {
        let d = dir("js-ok");
        let bundle = b"render()";
        assert_eq!(js_launch(&d, bundle), JsLaunch::Run);
        confirm_healthy(&d);
        for _ in 0..5 {
            assert_eq!(js_launch(&d, bundle), JsLaunch::Run);
        }
        assert!(!load(&d).has_unconfirmed());
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn a_replaced_binary_that_never_confirms_is_restored_from_the_kept_copy() {
        let d = dir("bin");
        let exe = d.join("app.exe");
        std::fs::write(&exe, b"old version").unwrap();
        let kept = keep_previous_binary(&d, &exe, "1.3.0").unwrap();
        assert_eq!(std::fs::read(&kept).unwrap(), b"old version");
        std::fs::write(&exe, b"new version, broken").unwrap();

        assert_eq!(binary_launch(&d, "1.3.0"), BinaryLaunch::Continue);
        assert_eq!(binary_launch(&d, "1.3.0"), BinaryLaunch::Continue);
        match binary_launch(&d, "1.3.0") {
            BinaryLaunch::Restore { previous, version } => {
                assert_eq!(version, "1.3.0");
                restore_binary(&exe, &previous).unwrap();
            }
            other => panic!("expected a restore, got {other:?}"),
        }
        assert_eq!(std::fs::read(&exe).unwrap(), b"old version", "the old executable is back");
        assert_eq!(std::fs::read(d.join("app.exe.failed")).unwrap(), b"new version, broken", "and the bad one is kept aside");
        assert!(load(&d).is_bad("1.3.0"));
        assert_eq!(binary_launch(&d, "1.2.0"), BinaryLaunch::Continue, "the old version is not on trial");
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn a_confirmed_binary_drops_the_kept_copy_and_is_never_restored() {
        let d = dir("bin-ok");
        let exe = d.join("app.exe");
        std::fs::write(&exe, b"old").unwrap();
        let kept = keep_previous_binary(&d, &exe, "2.0.0").unwrap();
        assert_eq!(binary_launch(&d, "2.0.0"), BinaryLaunch::Continue);
        confirm_healthy(&d);
        assert!(!kept.exists(), "the copy of the old executable was removed");
        for _ in 0..5 {
            assert_eq!(binary_launch(&d, "2.0.0"), BinaryLaunch::Continue);
        }
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn a_binary_with_no_kept_copy_cannot_be_restored_but_the_failure_is_recorded() {
        let d = dir("bin-nocopy");
        let mut s = State::default();
        s.stage(Kind::Binary, "3.0.0");
        save(&d, &s).unwrap();
        assert_eq!(binary_launch(&d, "3.0.0"), BinaryLaunch::Continue);
        assert_eq!(binary_launch(&d, "3.0.0"), BinaryLaunch::Continue);
        assert_eq!(binary_launch(&d, "3.0.0"), BinaryLaunch::Continue, "nothing to go back to");
        assert!(load(&d).is_bad("3.0.0"));
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn restoring_puts_the_running_file_back_when_the_copy_fails() {
        let d = dir("bin-fail");
        let exe = d.join("app.exe");
        std::fs::write(&exe, b"running").unwrap();
        let err = restore_binary(&exe, &d.join("no-such-previous"));
        assert!(err.is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"running", "the executable was not lost");
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn nothing_on_trial_means_no_timer_is_needed() {
        let d = dir("idle");
        assert!(!load(&d).has_unconfirmed());
        let mut s = State::default();
        s.begin_launch(Kind::Js, "js-a");
        assert!(s.has_unconfirmed());
        s.confirm(Kind::Js);
        assert!(!s.has_unconfirmed());
        std::fs::remove_dir_all(d).ok();
    }
}
