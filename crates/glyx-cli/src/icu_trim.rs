//! Trim `icudtl.dat` to an app's declared locales so packaged apps stay light.
//!
//! icupkg (from ICU 77.1) removes named items from the ICU common-data
//! package. We keep every bundle of the requested languages and all data that
//! is not one language's, and remove the bundles of the other languages, at
//! the top level (`fr.res`, `ar_EG.res`) and in the folders of names and sort
//! orders (`curr/fr.res`, `coll/ja.res`): 10.8 MB becomes 6 MB.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use super::cmd_package::{ensure_icupkg, icupkg_command};
use super::signed_asset;

/// The languages to keep for the declared locales: `["fr-CA", "zh_TW"]` is `fr` and `zh`, and always `en`, which so much code names
/// itself (`toLocaleString('en-US')`). A language is kept whole, with all its regions and
/// scripts (30 KB for English): `zh_TW` is an alias that needs `zh_Hant_TW`, and an app that declares `en` still writes a British date
/// the British way.
fn languages(locales: &[String]) -> HashSet<String> {
    let declared = locales.iter().filter_map(|l| l.trim().split(['_', '-']).next()).filter(|l| !l.is_empty()).map(str::to_ascii_lowercase);
    let mut keep: HashSet<String> = declared.chain(["en".to_string()]).collect();
    // Bundles that are only an alias of another language's, or inherit from it (every such pair in ICU 77 but the obsolete `no_NO_NY`; `hi_Latn` needs `en`).
    for (language, base) in [("in", "id"), ("iw", "he"), ("mo", "ro"), ("nb", "no"), ("nn", "no"), ("sh", "sr"), ("tl", "fil")] {
        if keep.contains(language) { keep.insert(base.to_string()); }
    }
    keep
}

/// Folders of the package with one bundle per language: sort orders, and the names of currencies, languages, regions, units and time
/// zones. Not `brkitr` (word and line breaks: text in any script needs them), `rbnf` and `translit` (a few KB each).
const LANGUAGE_FOLDERS: [&str; 6] = ["coll", "curr", "lang", "region", "unit", "zone"];

/// The language of a locale bundle, at the top level or in one of [`LANGUAGE_FOLDERS`]: `de.res`, `de_AT.res` and `curr/de.res` are all
/// `de`. `None` for everything else in the package.
///
/// The rest belongs to every language and must stay: `plurals`, `zoneinfo64` and `metaZones` (time zones), `supplementalData`,
/// `numberingSystems`, `root` and `pool` (the strings the other bundles share, in every folder), `res_index`... Without those `Intl`
/// throws, and V8 ends the process on the first date it formats.
fn bundle_language(item: &str) -> Option<&str> {
    let name = item.strip_suffix(".res")?;
    let name = match name.split_once('/') {
        Some((folder, name)) => LANGUAGE_FOLDERS.contains(&folder).then_some(name)?,
        None => name,
    };
    let language = name.split('_').next().unwrap_or("");
    (name != "res_index" && (2..=3).contains(&language.len()) && language.bytes().all(|b| b.is_ascii_lowercase())).then_some(language)
}

/// Trim `in_dat` to `locales`, writing the result to `out_dat`.
///
/// Only the bundles of languages that are not kept are removed (see [`languages`]). Returns
/// the number of items removed (for reporting). On empty trim it just copies.
/// `icupkg` is an optional override path (from `--icupkg` / `$GLYX_ICUPKG`).
pub(super) fn trim_icu_data(
    locales: &[String],
    in_dat: &Path,
    out_dat: &Path,
    icupkg: Option<PathBuf>,
) -> Result<usize> {
    let icupkg = ensure_icupkg(icupkg)?;

    // 1. List the package items (prefix auto-stripped to `af.res`, etc.).
    //
    // `icupkg -l` validates internal dependencies and exits non-zero when the
    // data is internally inconsistent (e.g. `brkitr/ko.res` references a
    // `brkitr/line_cj.brk` that isn't present). It still prints the full item
    // list to stdout first, so we use the listing and only bail when it's
    // actually empty — the dependency warning is non-fatal for trimming
    // because the remove step runs with `--ignore-deps`.
    let out = icupkg_command(&icupkg)
        .args(["-l", "--auto_toc_prefix", in_dat.to_str().unwrap()])
        .output()
        .with_context(|| format!("failed to run icupkg -l on {}", in_dat.display()))?;
    let listing = String::from_utf8_lossy(&out.stdout);
    if listing.lines().filter(|l| !l.trim().is_empty()).count() == 0 {
        bail!(
            "icupkg -l produced no listing: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let keep = languages(locales);
    let remove: Vec<String> = listing
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .filter(|l| bundle_language(l).is_some_and(|language| !keep.contains(language)))
        .map(|l| l.to_string())
        .collect();

    if remove.is_empty() {
        std::fs::copy(in_dat, out_dat)
            .with_context(|| format!("copy {} → {}", in_dat.display(), out_dat.display()))?;
        return Ok(0);
    }

    // 2. Write the remove list and run icupkg -r.
    let list_path = out_dat.with_extension("remove.txt");
    std::fs::write(&list_path, remove.join("\n"))
        .with_context(|| format!("write remove list {}", list_path.display()))?;

    let status = icupkg_command(&icupkg)
        .args([
            "-r",
            list_path.to_str().unwrap(),
            "--auto_toc_prefix",
            "--ignore-deps",
            "-tl",
            in_dat.to_str().unwrap(),
            out_dat.to_str().unwrap(),
        ])
        .status()
        .with_context(|| "failed to run icupkg -r")?;
    if !status.success() {
        bail!("icupkg -r failed to trim {}", in_dat.display());
    }
    let _ = std::fs::remove_file(&list_path);
    Ok(remove.len())
}

/// Resolve the app's declared locales from its resolved glyx config.
/// Defaults to `["en"]` when unset or unreadable.
pub(super) fn read_app_locales() -> Vec<String> {
    match super::resolve_config_json() {
        Ok(json) => {
            let v: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
            let locales = v
                .get("locales")
                .and_then(|a| a.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<String>>()
                })
                .filter(|v: &Vec<String>| !v.is_empty());
            locales.unwrap_or_else(|| vec!["en".to_string()])
        }
        Err(_) => vec!["en".to_string()],
    }
}

/// The full ICU data that is trimmed to the app's locales.
///
/// In the glyx source checkout it is the `icudtl.dat` in the glyx-runtime crate. Everywhere else (a
/// JS developer who installed the CLI) it is the release's `glyx-icudtl-<version>.dat`, signed with
/// the capability key: downloaded once into `~/.glyx/icu/`, verified before use. V8 reads this
/// file straight into memory, so an unverified one is as dangerous as an unverified native module.
fn full_icu_path() -> Result<PathBuf> {
    if let Some(ws) = super::find_workspace_root()? {
        let p = ws.join("crates").join("glyx-runtime").join("icudtl.dat");
        if p.exists() {
            return Ok(p);
        }
    }
    let version = env!("CARGO_PKG_VERSION");
    let path = signed_asset::fetch_verified(
        &ICU_KIND,
        &super::glyx_dir(),
        &icu_asset_name(version),
        version,
        super::tools::tools_base().as_deref(),
        &glyx_verify::CAP_PUBKEY,
        &|url, max| signed_asset::http_get(url, max),
    )?;
    Ok(path)
}

/// Far more than the 10 MB ICU 77 data; a limit so a bad mirror cannot fill the disk.
const ICU_KIND: signed_asset::Kind = signed_asset::Kind {
    what:       "ICU data",
    cache_dir:  "icu",
    mirror_dir: "icu",
    max_bytes:  64 * 1024 * 1024,
};

/// `glyx-icudtl-0.2.0.dat` — the release asset (and, with `.sig`, its signature).
fn icu_asset_name(version: &str) -> String {
    format!("glyx-icudtl-{version}.dat")
}

/// Trim `icudtl.dat` to the app's locales and place the result at
/// `bin_dir/icudtl.dat`. Returns the destination path. Safe to call repeatedly.
/// `icupkg` is an optional override path (from `--icupkg` / `$GLYX_ICUPKG`).
///
/// Returns `None` for the QuickJS engine, which has no ICU (`Intl` is a V8 feature here): nothing is
/// downloaded, trimmed or shipped.
pub(super) fn trim_icu_for_app(project_name: &str, bin_dir: &Path, icupkg: Option<PathBuf>) -> Result<Option<PathBuf>> {
    if !engine_uses_icu(&super::read_engine_from_config()) {
        return Ok(None);
    }
    let locales = read_app_locales();
    let full = full_icu_path()?;
    std::fs::create_dir_all(bin_dir)?;
    let out = bin_dir.join("icudtl.dat");
    // Made in a folder next to it and moved into place: an app that is running has the old one mapped (see `replace_mapped`). A folder
    // and not another name, because icupkg refuses to write a file whose name does not end in `.dat`.
    let new_dir = bin_dir.join(".icu-new");
    std::fs::create_dir_all(&new_dir)?;
    let new = new_dir.join("icudtl.dat");

    let orig = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
    // Trimming is only a size optimisation. If it cannot be done (no `icupkg` for this platform, the
    // download failed, the tool did not run), ship the full data rather than none: without ICU data
    // the app has no `Intl` at all.
    let removed = match trim_icu_data(&locales, &full, &new, icupkg) {
        Ok(n) => n,
        Err(e) => {
            log::warn!("ICU trim skipped ({e:#}); shipping the full ICU data instead");
            std::fs::copy(&full, &new)
                .with_context(|| format!("copy {} → {}", full.display(), new.display()))?;
            replace_mapped(&new, &out)?;
            let _ = std::fs::remove_dir_all(&new_dir);
            println!("✓ ICU data: full ({:.1} MB; could not trim to [{}])", orig as f64 / 1_048_576.0, locales.join(","));
            return Ok(Some(out));
        }
    };
    replace_mapped(&new, &out)?;
    let _ = std::fs::remove_dir_all(&new_dir);
    let trimmed = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    let pct = if orig > 0 {
        (100 * (orig - trimmed) / orig) as u32
    } else {
        0
    };
    println!(
        "✓ ICU data: {} locales [{}] — removed {} items, {:.1} MB → {:.1} MB (-{}%)",
        project_name,
        locales.join(","),
        removed,
        orig as f64 / 1_048_576.0,
        trimmed as f64 / 1_048_576.0,
        pct,
    );
    Ok(Some(out))
}

/// Move `new` over `old`, which a running app may have mapped: writing into it would change or cut short the data under that app and end
/// it. A rename leaves the app its old file; Windows refuses one while the file is mapped, so the same data is left in place there.
fn replace_mapped(new: &Path, old: &Path) -> Result<()> {
    let same = std::fs::read(new).ok().is_some_and(|n| std::fs::read(old).is_ok_and(|o| n == o));
    if same {
        let _ = std::fs::remove_file(new);
        return Ok(());
    }
    std::fs::rename(new, old).with_context(|| format!("replace {} (if the app is running, close it)", old.display()))
}

/// Only the V8 engine loads ICU data; the QuickJS runtime does not use it.
fn engine_uses_icu(engine: &str) -> bool {
    engine != "quickjs"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// They were removed once, which nobody saw because V8's library had a second, full copy of the data.
    #[test]
    fn data_shared_by_all_languages_is_never_a_locale_bundle() {
        for shared in ["currencyNumericCodes", "dayPeriods", "genderList", "grammaticalFeatures", "icustd", "icuver", "keyTypeData", "langInfo",
            "metaZones", "metadata", "numberingSystems", "pluralRanges", "plurals", "pool", "res_index", "root", "supplementalData",
            "timezoneTypes", "units", "windowsZones", "zoneinfo64"] {
            assert_eq!(super::bundle_language(&format!("{shared}.res")), None, "{shared} must stay");
        }
        for shared in ["curr/pool.res", "curr/root.res", "curr/supplementalData.res", "curr/res_index.res", "zone/tzdbNames.res", "coll/ucadata.icu",
            "coll/root.res", "brkitr/ja.res", "brkitr/thaidict.dict", "translit/el.res", "rbnf/ja.res", "nfkc.nrm", "cnvalias.icu"] {
            assert_eq!(super::bundle_language(shared), None, "{shared} must stay");
        }
        for (bundle, language) in [("de", "de"), ("fil", "fil"), ("en_US_POSIX", "en"), ("sr_Latn_RS", "sr"), ("es_419", "es"), ("zh_Hant_TW", "zh"),
            ("curr/de", "de"), ("coll/de__PHONEBOOK", "de"), ("zone/pt_PT", "pt")] {
            assert_eq!(super::bundle_language(&format!("{bundle}.res")), Some(language));
        }
    }

    #[test]
    fn a_declared_locale_keeps_its_whole_language_however_it_is_written() {
        let kept = super::languages(&["en-GB".into(), " zh_TW ".into(), "FR".into(), "".into()]);
        assert_eq!(kept, ["en", "zh", "fr"].map(String::from).into());
    }

    #[test]
    fn a_language_kept_in_another_ones_bundle_brings_it_along_and_english_always_stays() {
        assert_eq!(super::languages(&["nb-NO".into()]), ["en", "nb", "no"].map(String::from).into());
        assert_eq!(super::languages(&["tl".into()]), ["en", "tl", "fil"].map(String::from).into());
        assert_eq!(super::languages(&[]), ["en"].map(String::from).into());
    }

    #[test]
    fn replacing_the_data_never_writes_into_the_file_an_app_has_open() {
        use std::io::Read;
        let dir = std::env::temp_dir().join(format!("glyx-icu-replace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (new, old) = (dir.join("new"), dir.join("old"));
        std::fs::write(&old, b"old data").unwrap();
        let mut open = std::fs::File::open(&old).unwrap();

        std::fs::write(&new, b"new").unwrap();
        super::replace_mapped(&new, &old).unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), b"new");
        let mut seen = String::new();
        open.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, "old data");

        std::fs::write(&new, b"new").unwrap();
        super::replace_mapped(&new, &old).unwrap();
        assert!(!new.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_v8_engine_uses_icu_data() {
        assert!(engine_uses_icu("v8"));
        assert!(!engine_uses_icu("quickjs"));
    }

    #[test]
    fn the_icu_asset_is_named_per_version_and_lives_under_icu() {
        assert_eq!(icu_asset_name("0.2.0"), "glyx-icudtl-0.2.0.dat");
        let a = icu_asset_name("0.2.0");
        assert_eq!(
            signed_asset::asset_url(&ICU_KIND, &a, "0.2.0", None),
            "https://github.com/glyx-dev/glyx/releases/download/v0.2.0/glyx-icudtl-0.2.0.dat",
        );
        assert_eq!(
            signed_asset::asset_url(&ICU_KIND, &a, "0.2.0", Some("https://mirror.example")),
            "https://mirror.example/icu/glyx-icudtl-0.2.0.dat",
        );
        let root = std::path::Path::new("/home/u/.glyx");
        assert_eq!(
            signed_asset::cache_path(&ICU_KIND, root, &a),
            root.join("icu").join("glyx-icudtl-0.2.0.dat"),
        );
    }
}
