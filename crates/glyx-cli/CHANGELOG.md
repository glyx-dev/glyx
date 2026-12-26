# Changelog

## [Unreleased]

## [0.2.3] - 2026-12-26

### Fixed
- **The prebuilt Linux CLI works on glibc 2.35 again** (Ubuntu 22.04). 0.2.1 and 0.2.2 were built on `ubuntu-latest` after it moved to glibc 2.43, so the CLI failed with `version 'GLIBC_2.43' not found`. It is now built in an `ubuntu:22.04` container and checked by `.github/scripts/check_glibc.sh` before upload; a CI job runs the same check on pull requests.

## [0.2.2] - 2026-12-04

### Changed
- **The `.claude/SKILLS.md` a new project gets is current.** It named an API that never existed (`dialog.showOpenDialog`) and a renamed prop (`_veloxOnMount`); it now lists the CLI commands, the `network` and `shellExec` capability keys, `useScaleFactor`, `shell.run`/`shell.spawn`, and what `binding not available` and a `Canvas3D` that draws nothing mean. A test keeps the examples' copies identical to it.

## [0.2.1] - 2026-12-04

### Security
- `zip` 2 → 9 (the crate that writes and unpacks `glyx package` archives; fixes the "Zip Cloaking" and symlink advisories), and locked `rustls` 0.23.46, `rand` 0.8.6 and `cookie` 0.18.3 for their advisories.
- The updater no longer builds `self_update`'s unused zip and tar extraction, and `ffmpeg-sidecar` is 2.7.1: no copy of `zip` 2 or 4 is left in the build.

### Added
- **`glyx keys`: the keys that sign your app's own updates.** `glyx keys new` makes an Ed25519 pair (the private key as 32 raw bytes, never written over an existing file, mode 600 on Unix) and prints the public key and the `updater.publicKeys` config to add; `glyx keys sign <file> --key <file>` (or `--key-env <VARIABLE>`, for a CI secret as base64 or hex) writes `<file>.sig`; `glyx keys verify <file> --public <key>` checks a file as an installed app would; `glyx keys public --key <file>` prints the public key. Needed because an app's updates were checked against Glyx's own key. 7 tests.
- **`glyx build` and `glyx package` ship the AVX2 build of the `ai` module** next to the plain one on x86-64 (Windows, Linux, Intel Macs), downloaded and signature-checked like the other modules; a release without it (an older one) is not an error and the plain module is used. The app carries the module twice. The lock file pins it as `ai_avx2`.
- **`glyx dev --devtools` prints the DevTools link** (it only did with `--open`); `--open` also opens it in the browser.
- **`glyx dev` builds the media library from source in a source checkout** (Windows): `glyx-media-c`'s own scripts, into `<checkout>/target/glyx-media-local`, with the app pointed at it by `GLYX_MEDIA_DIR`; again only when the C sources, the header or the build script change. The user cache keeps the signed release library that `glyx build` packages. It falls back to the release download when MSVC is missing or the build fails, and `GLYX_MEDIA_NO_BUILD=1` downloads instead.
- **`glyx build` precompiles a QuickJS app** with the runner it embeds it in (`glyx-runner --glyx-compile-js`), so the app starts without being parsed; the source stays in the trailer as the fallback. `GLYX_NO_PRECOMPILE=1` ships the source alone.

### Fixed
- **A built or packaged app broke when it was not started from the project folder.** The starter app shows `./public/glyx-mark.svg`, a path the app resolves against the folder it is started from, and neither `glyx build` nor `glyx package` put `public/` anywhere near the executable (packaging copied only `assets/` and `migrations/`): started from `target/release` (a double-click) the image failed and the whole app's first evaluation aborted, leaving a blank window, while the same exe worked when started from the project folder. `public/`, `assets/` and `migrations/` are now copied next to the binary by `glyx build` and shipped by `glyx package` (`copy_static_folders`, the same step that already placed the fonts and the ICU data). Found by following a JavaScript developer's path on a machine with only Node; checked by starting the exe from its own folder. 3 tests.
- **The first `glyx build` could fail at its last step on Windows** with "open …exe for append: The process cannot access the file because it is being used by another process": the runner was copied a moment before, and an antivirus scan or the indexer still held the new file. Opening it for the app's trailer now waits and retries for about 9 s on that error (and on no other). Two retries had made the same build pass. 4 tests.
- **A native project's `glyx dev` ran without ICU data** (`Intl` and `toLocaleString` were unavailable, with a warning): it placed the data under the project's own `target/debug`, but cargo builds the executable into the workspace's `target/debug`. The app is now pointed at the file with `GLYX_ICU_DATA`.
- **Videos did not play in a native project run with `glyx dev` ("glyx-media DLL not loaded").** A native project runs with `cargo run`, which never fetched the media library, and the library is named for the Glyx version that needs it (`glyx-media-0.2.0-...`), so an older one left in `~/.glyx/cache/media` (`glyx-media-1.0.0-...`) was never picked up. `glyx dev` now downloads this version into the cache (when the app declares video, camera or microphone) and says plainly when it cannot. The check for those capabilities also reads `glyx.config.ts`, not only `glyx.config.json`, so a TypeScript config no longer skips staging the media library for `glyx dev` and `glyx build`.
- The "media library not available" error names the file this Glyx wants, where it looked, and any other version found in the cache, instead of pointing at `glyx runtime build`.

### Changed
- **`glyx build` skips the V8 snapshot for a QuickJS project** (`engine: 'quickjs'`): QuickJS cannot use one, so it no longer downloads the release's base snapshot or builds one, and the binary's snapshot section is empty.

### Added
- **`Intl` and `toLocaleString()` work outside the Glyx source checkout.** The V8 runners are built without embedded ICU data, and the CLI
  used to trim it from a file that exists only in the checkout, so for a JS developer the app ran with "ICU data not loaded". The release
  now publishes the full ICU data (`glyx-icudtl-<version>.dat`) signed with the capability key; `glyx dev`, `glyx build` and
  `glyx package` download it once into `~/.glyx/icu/`, verify the signature before using it, trim it to the app's `locales` and ship it
  next to the binary. If trimming is not possible on the machine they ship the full data (about 10 MB) instead of none. `GLYX_TOOLS_BASE`
  mirrors it (`$GLYX_TOOLS_BASE/icu/`). QuickJS projects skip all of this: ICU is a V8 feature in Glyx.
- **`glyx create --typescript`** (alias `--ts`) writes the app as TypeScript: `src/app.tsx` (or `ui/app.tsx` for `--native`), a `tsconfig.json`, and `typescript` and `@types/react` in `devDependencies`, with a `check` script. All four templates are typed. `glyx check` type-checks with the project's own TypeScript, run by Node (it never downloads a compiler, and says how to add one when it's missing). Every `@glyx-dev/*` package now ships type declarations; see the TypeScript guide.
- **Bun is no longer required.** Apps are bundled with esbuild, whichever package manager the project uses: the one in the project's `node_modules`, or a pinned release that is downloaded once, checked against a built-in SHA-512 and cached in `~/.glyx/tools/`. Bun is only a fallback when esbuild can't be fetched, or when `GLYX_BUNDLER=bun`. `glyx.config.ts` is bundled and run with Node (or Bun, if that's the backend). New variables: `GLYX_BUNDLER`, `GLYX_ESBUILD`, `GLYX_BUNDLER_NO_DOWNLOAD`; `GLYX_TOOLS_BASE` mirrors the esbuild download. The bundling lives in the new `glyx-bundler` crate, shared by the CLI and the runner.
- **glyx-media is downloaded for you.** `glyx dev` and `glyx package` now fetch the glyx-media library and its FFmpeg libraries from the GitHub Release of your Glyx version into `~/.glyx/cache/media/` when an app declares `video`, `camera` or `microphone`, so updating Glyx brings the matching media library along, as it does for the runner. A cached file that no longer verifies is fetched again; a library you built yourself is never replaced. `GLYX_MEDIA_NO_DOWNLOAD=1` turns it off, and `GLYX_TOOLS_BASE` points it at a mirror (`$GLYX_TOOLS_BASE/media/`).
- **`glyx build` makes a single-file app without Rust.** Snapshot mode needs a V8 snapshot, and making one used to need the glyx source workspace, so a JS developer silently got bundle mode. The release now publishes a signed base snapshot for each platform (it holds only the runtime's stubs, so it is the same for every app), and `glyx build` downloads it into `~/.glyx/snapshots/`, verifies its signature before using it, and appends it to the runner. A project with its own `js/polyfills.js`, a platform without a published snapshot, or being offline still falls back to bundle mode with the reason printed; a snapshot whose signature does not verify stops the build. `GLYX_TOOLS_BASE` mirrors it (`$GLYX_TOOLS_BASE/snapshots/`).
- **Intel Macs.** The release builds the runner, the CLI, the capability modules and the base snapshot for `x86_64-apple-darwin` on a native Intel runner, so `glyx` installs and runs on Intel Macs. Capability modules for Intel are named `glyx_cap_<name>-macos-x64.dylib`; the Apple silicon names are unchanged.
- **`glyx-snapshot --base <out>`** builds the base snapshot (the same inputs the release uses).

### Fixed
- **The downloaded `icupkg` (the ICU trimming tool) could not start on Windows and Linux.** It was copied out of its archive without the
  ICU libraries it loads. It now runs from the extracted folder, with the libraries beside it.
- **`glyx dev` no longer crashes with `jsx_dev_runtime.jsxDEV is not a function`.** A project whose `tsconfig.json` says `"jsx": "react-jsx"` made the bundler emit React's *development* JSX calls while the bundle was built against React's *production* package, which has none. The JSX transform is now forced to match the React build, whatever the tsconfig says (including `react-jsxdev` and the classic `react`), by extending the project's tsconfig with a generated one rather than editing it, so path aliases and the rest of it are kept. Components no longer need `import React`.
- **The FFmpeg libraries next to glyx-media are now verified.** The signed manifest lists each library and its SHA-256, and the loader refuses a library that doesn't match, instead of loading whatever was beside the signed library. `glyx package` copies exactly the libraries the manifest lists.
- **glyx-media's version follows Glyx's** (it was fixed at 1.0.0, which no release produced), so the library a release builds is the one the CLI and runner look for.
- The release workflow refuses to publish an unsigned glyx-media on a tag build.

### Changed
- **glyx-media on macOS and Linux ships an LGPL-only FFmpeg.** The release workflow no longer links against Homebrew's or the distribution's FFmpeg, which include GPL components (x264, x265). macOS builds FFmpeg 9.0.1 from source (LGPL, no external libraries) and Linux uses BtbN's LGPL shared build, the same source as Windows; both are bundled next to `glyx-media` (`glyx-ffmpeg-libs-<version>-<platform>-<arch>.tar.gz` on the release, with the licence texts and a source offer) so users no longer need FFmpeg installed. A check fails the build if the libraries are not LGPL-only. Without `libx264`, encoding uses the platform encoders (VideoToolbox, VAAPI, NVENC and others) or `mpeg4`.
- **glyx-media for Intel Macs is back**, cross-compiled with the same LGPL FFmpeg. (The release workflow briefly dropped it when Homebrew stopped supporting Intel.)

## [0.2.0] - 2026-10-05

### Added
- **`glyx package` writes FFmpeg's licence notice.** When an app ships FFmpeg libraries, `LICENSES/ffmpeg/` gets a `NOTICE.txt` (which libraries, the licence and version they report, and that they are separate replaceable libraries) plus the matching licence texts (LGPL 3 also adds the GPL 3 it refers to). The licence is read from the libraries themselves and the strictest one wins; GPL or unrecognised builds print a warning. Covers Windows, macOS and Linux packages.
- **Glyx DevTools.** `glyx dev --devtools [port]` serves the Glyx DevTools Protocol on both JS engines (default port 9228; the address and a session token go to `target/glyx/devtools.json`), and `--open` opens the UI attached to the app. `glyx inspect [--port <p>] [--no-open]` serves the DevTools UI on `127.0.0.1` (default port 9227) and lists the dev apps running in the project, its subfolders, or anywhere with `GLYX_DEVTOOLS_PORT` set. Panels: Overview, Inspector, Console, Performance, Animations, Memory, Layout, Network, CPU profiler. Dev builds only.
- **`glyx mcp`** serves running dev apps to AI agents over MCP (stdio): list apps, read the UI as an outline, click, type, scroll, wait, screenshot, evaluate JavaScript, read the console. The VS Code extension has **Open DevTools on…** and **Copy MCP Server Config** commands.
- Cached `glyx-runner` binaries (`~/.glyx/runners/<engine>/<profile>/`) are now
  stamped with the `glyx-cli` version that produced them. `glyx dev`/`glyx build`
  print a one-line notice when a cached runner's stamp doesn't match the CLI
  version currently running (including runners cached before this stamping
  existed, which have no stamp at all). This is notify-only — it never
  auto-rebuilds or invalidates the cache, so an ordinary `glyx dev`/`glyx build`
  never surprises anyone with an unrequested rebuild. Refreshing is always a
  manual `glyx runtime build --force`.
- Previously, the runner cache had no version awareness at all: upgrading
  `glyx-cli` while a runner was already cached meant every subsequent command
  silently kept using the old cached runner indefinitely, with no signal that a
  newer one existed.

### Changed
- **The Windows media library is built against LGPL FFmpeg.** The build script downloads an LGPL shared FFmpeg build, so apps that ship it take on no GPL obligations (the libraries stay separate DLLs next to the app). Only the five libraries the wrapper links to (`avcodec`, `avformat`, `avutil`, `swresample`, `swscale`) are used; `avfilter` and `avdevice` are gone. Video encoding picks the best H.264 encoder the machine has (hardware first) and falls back to MPEG-4 instead of requiring the GPL-only `libx264`. On Linux and macOS the media library uses the system FFmpeg, so its licence is whatever that build carries.
- `glyx build` and `glyx dev` keep a debug bundle's source map separate (`pm::SourceMap`) instead of inlining it in release output (see Fixed).

### Fixed
- `glyx package` shipped the app's own `js/` source folder (including `.jsx`
  source files and dev bundles) instead of only the bundle the app actually
  loads. Packages now contain just that one bundle, at the same relative
  path. Release builds also no longer embed an inline source map in the
  bundle — a source map carries the full original source text, so this was
  shipping readable source even when `js/` itself wasn't copied. The map is
  now written to `target/glyx/sourcemaps/` instead, kept on the developer's
  machine (never packaged) to decode a user's crash stack trace back to
  real file/line.
- `glyx package` didn't copy the glyx-media DLL's signed manifest/signature
  sidecar files, so a release build's media DLL (video, camera, microphone)
  silently refused to load for users. It also copied every DLL in the media
  cache rather than just the five FFmpeg libraries the wrapper actually
  links to (stale versions, `avfilter`/`avdevice` it doesn't use). Both
  fixed; packaging also now warns when the cached media DLL is an unsigned
  local dev build, since a packaged app would refuse that too.
- `glyx package` never copied the trimmed `icudtl.dat` `glyx build` writes
  next to the binary, so packaged apps silently lost `Intl.*` and
  `toLocaleString()`. Now copied, with a warning if it's missing.
- For an app inside a Cargo workspace (e.g. the bundled examples), `glyx
  build` wrote ICU data and capability modules to where it expected the
  binary to be rather than where cargo actually placed it (the workspace's
  shared `target/`), so they silently went to the wrong — and unused —
  folder.
- Capability-module staging could try to copy a just-built module onto
  itself (when the build output and the staging destination are the same
  path), which Windows reports as a file-in-use error rather than a no-op.
- The Windows zip (`Compress-Archive`) wrote backslash path separators
  (`js\app.js`), which the zip format doesn't allow — unzipping on
  macOS/Linux (and some Windows tools) turned those into oddly-named flat
  files instead of folders. `glyx package` now writes the zip itself with
  forward-slash paths. The Linux tarball also now contains the app's whole
  folder (binary + its files + licences), not just the bare binary.

## [0.1.0] - 2026-08-07

- Initial public release.
