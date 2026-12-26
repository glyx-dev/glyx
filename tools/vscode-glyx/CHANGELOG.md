# Changelog

## [Unreleased]

## [0.2.3] - 2026-12-26

- No changes in this package; released alongside Glyx 0.2.3.

## [0.2.2] - 2026-12-04

### Fixed
- **Build and Package with a target work.** The extension passed `--target windows`, which `glyx build` and `glyx package` do not accept: the target is an argument (`glyx build windows`).
- **New projects use the configured CLI** (`glyx.cliPath`) and ask for TypeScript or JavaScript (`--typescript`).
- **The project name** is read from `glyx.config.ts` too, not only from `glyx.config.json`.
- **Run from the explorer's context menu** on `glyx.config.ts` as well as `glyx.config.json`.
- **The config schema knows the current options**: `window.renderMode`, `maxFps`, `maxJsHeapMb`, `labelCacheEntries`, `canvasCacheMb`, `preventDuplicateWindows`, `settings`, `fonts`, `dev.inspect`, `updater.publicKeys`, and the `env` and `usb` capabilities. Window sizes are said to be physical pixels, and `minWidth` and `minHeight`, which the config never accepted, are gone.
- Removed the `glyx.autoOpenDevTools` setting, which did nothing.

### Added
- The config schema has `window.units`.
- Package asks for an archive or an installer (`--installer`). `glyx` tasks may run `check` and `test`.

## [0.2.1] - 2026-12-04

- No changes in this package; released alongside Glyx 0.2.1.

## [0.2.0] - 2026-10-05

### Added
- `Glyx: Open DevTools on…` (`glyx.openDevtoolsPanel`) asks which DevTools panel to open and opens it directly. The panel id travels in the DevTools URL, so the UI starts on it.
- `Glyx: Copy MCP Server Config` (`glyx.copyMcpConfig`) copies a ready-to-paste `mcpServers` entry that runs `glyx mcp`, for an AI agent's MCP settings.
