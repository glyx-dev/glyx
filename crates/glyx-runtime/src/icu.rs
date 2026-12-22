//! ICU integration for v8 150 (ICU 77).
//!
//! v8 needs ICU data loaded **once, before `v8::V8::initialize()`**. We call
//! [`init`] from [`crate::init_v8`].
//!
//! Data source precedence:
//!   1. `$GLYX_ICU_DATA`, else the data inside the executable ([`use_data_in`]), else
//!      `icudtl.dat` next to it.
//!      This lets `glyx build` / `glyx package` ship a *trimmed* dataset
//!      (only the app's declared locales) so packaged apps stay light.
//!   2. Embedded `icudtl.dat` — only when the `embed-icu` feature is on
//!      (default for tests/dev; OFF for app builds via `glyx-core`).
//!
//! The trimming is in glyx-cli's `icu_trim.rs`.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once};

/// Where the ICU data is: a whole file, or `(offset, length)` inside one.
type Source = (PathBuf, Option<(u64, usize)>);

static GIVEN: Mutex<Option<Source>> = Mutex::new(None);

/// Use the ICU data the runner found inside its own executable, `len` bytes at `offset` of `file`, instead of the `icudtl.dat` next to
/// it. Call before the first runtime.
pub fn use_data_in(file: PathBuf, offset: u64, len: usize) {
    *GIVEN.lock().unwrap_or_else(|e| e.into_inner()) = Some((file, Some((offset, len))));
}

#[cfg(feature = "embed-icu")]
const ICU_DATA: &[u8] = include_bytes!("../icudtl.dat");

/// ICU wants its data 16-aligned.
const ICU_ALIGN: usize = 16;

/// The bytes at `source`, for the whole process (V8 keeps a pointer into them).
///
/// They are mapped, not read: an app uses a small part of the 6 to 10 MB, and the pages it does use belong to the file, so the system
/// can share them and drop them instead of counting them as the app's own memory. Whoever replaces the file must write a new one and
/// rename it (`glyx dev` and `glyx build` do): cutting a mapped file short ends the process that has it mapped.
fn load(path: &Path, part: Option<(u64, usize)>) -> std::io::Result<&'static [u8]> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let (offset, len) = part.unwrap_or((0, size as usize));
    if len == 0 || offset.checked_add(len as u64).is_none_or(|end| end > size) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "the ICU data is empty or cut short"));
    }

    // Safety: the file is not written while the app runs (see above).
    match unsafe { memmap2::MmapOptions::new().offset(offset).len(len).map(&file) } {
        Ok(map) if (map.as_ptr() as usize).is_multiple_of(ICU_ALIGN) => return Ok(&**Box::leak(Box::new(map))),
        Ok(_) => log::debug!("ICU: data in {} is not aligned; reading it", path.display()),
        Err(e) => log::debug!("ICU: could not map {} ({e}); reading it", path.display()),
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0u8; len];
    file.read_exact(&mut bytes)?;
    Ok(bytes.leak())
}

/// Load the ICU data the app ships: the first source that is there.
fn load_external_icu() -> Option<&'static [u8]> {
    let mut candidates: Vec<Source> = Vec::new();
    if let Ok(p) = std::env::var("GLYX_ICU_DATA") {
        candidates.push((PathBuf::from(p), None));
    }
    candidates.extend(GIVEN.lock().unwrap_or_else(|e| e.into_inner()).take());
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push((dir.join("icudtl.dat"), None));
        }
    }

    for (path, part) in &candidates {
        match load(path, *part) {
            Ok(bytes) => {
                log::debug!("ICU: loaded external data from {}", path.display());
                return Some(bytes);
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::warn!("ICU: could not load {}: {e}", path.display()),
        }
    }
    None
}

/// Initialize ICU data. Safe to call multiple times — runs at most once.
pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Some(bytes) = load_external_icu() {
            if v8::icu::set_common_data_77(bytes).is_ok() {
                return;
            }
            log::warn!("ICU: external data rejected by v8; falling back");
        }

        #[cfg(feature = "embed-icu")]
        {
            if v8::icu::set_common_data_77(ICU_DATA).is_ok() {
                return;
            }
        }

        // The released runners have no copy of their own (.github/scripts/slim_v8.sh); a local build still has V8's.
        log::error!(
            "ICU data not loaded: Intl and toLocaleString() may throw, and formatting a date may end the app. \
             Ship the icudtl.dat that `glyx build` puts next to the executable."
        );
    });
}

/// Set the default ICU locale used by `Intl.*` / `toLocaleString()` when no
/// locale is given explicitly. Driven by the app config's `locales` list.
pub fn set_default_locale(locale: &str) {
    if !locale.is_empty() {
        v8::icu::set_default_locale(locale);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_file_and_a_part_of_one_load_whatever_the_offset() {
        let path = std::env::temp_dir().join(format!("glyx-icu-load-{}", std::process::id()));
        let bytes: Vec<u8> = (0..40_000u32).map(|i| i as u8).collect();
        std::fs::write(&path, &bytes).unwrap();

        assert_eq!(load(&path, None).unwrap(), &bytes[..]);
        // Aligned (mapped) and not aligned (read): both right, both aligned for ICU.
        for offset in [16usize, 4096, 20_000, 20_003] {
            let part = load(&path, Some((offset as u64, 5_000))).unwrap();
            assert_eq!(part, &bytes[offset..offset + 5_000]);
            assert!((part.as_ptr() as usize).is_multiple_of(ICU_ALIGN));
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn data_that_does_not_fit_its_file_is_an_error() {
        let path = std::env::temp_dir().join(format!("glyx-icu-short-{}", std::process::id()));
        std::fs::write(&path, b"").unwrap();
        assert!(load(&path, None).is_err());
        std::fs::write(&path, [0u8; 64]).unwrap();
        assert!(load(&path, Some((32, 33))).is_err());
        assert!(load(&path, Some((u64::MAX, 2))).is_err());
        let _ = std::fs::remove_file(&path);
    }
}
