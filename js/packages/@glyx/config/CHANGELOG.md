# Changelog

## [Unreleased]

## [0.2.3] - 2026-12-26

### Changed
- The `locales` comment says what trimming does now: a listed language is kept with all its regions (`en` covers `en-GB`), English is always included, and an unlisted language is formatted and sorted the default way.

## [0.2.2] - 2026-12-04

### Added
- **`window.units`**: `'physical'` (default) or `'logical'`, so lengths and the window size are logical pixels scaled to the display.

### Fixed
- **The types accept what the runtime accepts**: `capabilities.tray`, `menubar`, `autostart` and `print` (a TypeScript config with `menubar: true` was a type error), `fs.delete`, and `updater.publicKeys` (`UpdatePublicKey`).
- The `shellAgent` type's comment no longer says streaming `shell.spawn()` is unimplemented: it is built, under `shellExec`.

## [0.2.1] - 2026-12-04

### Added
- **`settings`**: `{ allowJsChanges?: boolean; lock?: string[] }` (`SettingsConfig`). Whether the app's JavaScript may change the runtime's settings (off by default, and then only the few marked for apps), and which settings are locked against every runtime change.
- `fonts`: the font files the app ships (`['assets/fonts/Inter.ttf']`), so a style's `fontFamily` can name them. `glyx build` copies them next to the binary. An entry can be `{ src, family }` to register the file under a name of your own.
- `window.canvasCacheMb`: the memory budget (0 to 256 MB, default 16) of the pixel cache for canvases that are repainted unchanged; 0 turns it off. The `GLYX_CANVAS_CACHE_MB` environment variable overrides it.
- `window.labelCacheEntries`: pin the shaped-text cache to a number of entries (16 to 1,000,000, about 2 KB each). Without it the cache sizes itself: it starts at 256, grows while a view shows more distinct strings than it holds (up to an 8 MB budget) and shrinks back when quiet. The `GLYX_LABEL_CACHE` environment variable overrides it.

## [0.2.0] - 2026-10-05

### Added
- `window.maxFps`: an optional frame-rate ceiling (15–500) for animation, video and drags. The default is the monitor's refresh rate. `60` halves animation work on a 120 Hz display.

### Fixed
- The package's own tests no longer exit the test runner. `defineConfig` exits the process by design (the CLI reads its JSON output), and the tests called it for real. As a result, `bun test js/packages`, which CI runs, stopped after this package with exit code 0, and the packages after it never ran. The tests now intercept the exit and assert on the printed JSON. Runtime behavior is unchanged.

## [0.1.0] - 2026-08-07

- Initial public release.
