// @glyx-dev/config — type-safe configuration helper for Glyx apps.
//
// Usage in glyx.config.ts:
//
//   import { defineConfig } from '@glyx-dev/config';
//   export default defineConfig({
//     window:       { title: 'My App', width: 1280, height: 800 },
//     capabilities: { fs: { read: ['**'] }, db: true },
//     dev:          { entry: 'js/app.tsx', output: 'js/app.js' },
//   });
//
// When the Glyx CLI executes this file via `bun run glyx.config.ts`,
// defineConfig prints the config as JSON to stdout and returns it.

export interface WindowConfig {
  title?:       string;
  width?:       number;
  height?:      number;
  /** 'windowed' | 'maximized' | 'fullscreen' */
  startupMode?: string;
  /** true = OS title bar (default). false = frameless / custom title bar. */
  decorations?: boolean;
  /** true = user can resize the window (default). false = fixed size, locked to width x height. */
  resizable?:   boolean;
  /**
   * GPU clear color before the first JS frame renders.
   * Format: '#rrggbb' or '#rrggbbaa'.
   * Match your app's root background to avoid a white flash on startup.
   */
  background?:  string;
  /**
   * Rendering backend.
   * - 'auto'    — pick per machine (default): tiny-skia on integrated/no GPU
   *               (software present, no wgpu), Vello on discrete GPUs.
   * - 'skia'    — tiny-skia CPU rasterizer + OS software present (~35 MB RSS).
   * - 'gpu'     — Vello GPU compute via wgpu (best visual quality; required
   *               up-front for Canvas3D-heavy apps, though Canvas3D also
   *               upgrades automatically from 'skia'/'auto').
   * - 'cpu'     — Vello's built-in CPU path.
   * - 'direct2d' — Windows-only, experimental. OS/driver-managed Direct2D —
   *               measured to stay near 'skia'-like flat memory instead of
   *               Vello's persistent scene-buffer pool. Never auto-selected;
   *               falls back to 'skia' with a warning on non-Windows.
   * TinySkia can also be forced at runtime via GLYX_CPU_RENDER=1.
   */
  renderMode?:  'auto' | 'skia' | 'gpu' | 'cpu' | 'direct2d';
  /**
   * What a length is.
   * - 'physical' (default) — a physical pixel, as it always was. On a 2x display `width: 300` is half the size it has on a 1x display.
   * - 'logical' — a logical pixel: the framework scales everything to the display (2x on a Retina or 200% display, 1.75x at 175%). The
   *   window's `width` and `height`, every style length, `useWindowSize()`, `onLayout` and pointer positions are then the same on every
   *   display, and text and shapes are drawn sharp at the real resolution. `GLYX_SCALE_FACTOR=2` tries it on a 1x screen.
   */
  units?: 'physical' | 'logical';
  /** V8 heap cap in MB (16–512). Default: auto from bundle size. */
  maxJsHeapMb?: number;
  /**
   * Pin the shaped-text cache to this many entries (16–1,000,000; about 2 KB each). Default: the cache sizes itself,
   * starting at 256 entries, growing while a view shows more distinct strings than it holds (a big table, a canvas grid)
   * up to an 8 MB budget, and shrinking back when quiet. Set it to fix the size; the `GLYX_LABEL_CACHE` environment
   * variable overrides it.
   */
  labelCacheEntries?: number;
  /**
   * Memory budget, in MB (0–256, default 16), of the pixel cache for canvases. A canvas that is repainted unchanged
   * (because something next to it moved, or a tooltip glided over it) is drawn once into a bitmap and blitted after
   * that, instead of running its whole drawing again. 0 turns it off. The `GLYX_CANVAS_CACHE_MB` environment variable
   * overrides it. CPU renderer only (the GPU renderers repaint differently).
   */
  canvasCacheMb?: number;
  /**
   * Frame-rate ceiling (15–500) for continuous redraws: animations, video,
   * drags. Default: the monitor's refresh rate. `60` halves animation CPU on
   * a 120 Hz display. Applies to the CPU renderer; GPU and Direct2D follow
   * the display's vsync.
   */
  maxFps?: number;
  /**
   * When true, `glyxWindow.create({ title })` for a title that is already
   * open focuses the existing window and returns its handle instead of
   * opening a twin.  Per-call `allowDuplicate: true` bypasses this, and an
   * explicit per-call `key` dedupes regardless of this flag.  Child windows
   * with distinct titles are never affected.
   */
  preventDuplicateWindows?: boolean;
}

export interface FsCapability {
  read?:   string[];
  write?:  string[];
  /** Globs the app may delete. Left out: the `write` globs apply. `[]` blocks deleting altogether. */
  delete?: string[];
}

export interface NetworkCapability {
  allow?: string[];
}

export interface EnvCapability {
  allow?: string[];
}

export interface DeeplinkCapability {
  scheme:          string;
  singleInstance?: boolean;
}

/** Scoped shell access (Tier 1) — explicit binary allowlist. Distinct from
 *  the `shell` capability below, which only permits `openExternal()`. */
export interface ShellExecCapability {
  /** Exact binary names (or absolute paths) the app may spawn, e.g. `['git', 'ffmpeg']`. */
  allow: string[];
}

/** Agent-style shell access (Tier 2) — no binary allowlist, but every
 *  spawned process is hard-scoped to `scopeDir` and every invocation must
 *  be shown via the native activity overlay. A much higher trust level than
 *  `shellExec` — meant for apps like an AI coding assistant that can't
 *  enumerate which binaries they'll need ahead of time.
 *
 *  Status: capability + security enforcement exist; the native activity
 *  overlay is designed but not yet implemented. (Streaming output is built
 *  and works under `shellExec`: `shell.spawn()`.) */
export interface ShellAgentCapability {
  /** The only filesystem root spawned processes' cwd may resolve within. */
  scopeDir: string;
}

export interface Capabilities {
  fs?:              FsCapability;
  network?:         NetworkCapability;
  env?:             EnvCapability;
  deeplink?:        DeeplinkCapability;
  db?:              boolean;
  dialog?:          boolean;
  clipboard?:       boolean;
  notification?:    boolean;
  battery?:         boolean;
  usb?:             boolean;
  /** Opens a URL/file via the OS (rundll32/open/xdg-open) — `openExternal()`.
   *  NOT the same capability as `shellExec`/`shellAgent` below. */
  shell?:           boolean;
  shellExec?:       ShellExecCapability;
  shellAgent?:      ShellAgentCapability;
  mdns?:            boolean;
  /** System tray icons (`tray`). */
  tray?:            boolean;
  /** The native window menu bar (`menubar`): Windows and macOS. */
  menubar?:         boolean;
  /** Launch at login (`autostart`). */
  autostart?:       boolean;
  /** Printing files and listing printers (`print`). */
  print?:           boolean;
  system?:          boolean;
  power?:           boolean;
  storage?:         boolean;
  gamepads?:        boolean;
  globalShortcuts?: boolean;
  credentials?:     boolean;
  audio?:           boolean;
  video?:           boolean;
  camera?:          boolean;
  microphone?:      boolean;
  /** Native OS-embedded webview (WebView2/WKWebView/WebKitGTK) via the <WebView> component. */
  webview?:         boolean;
  ai?:              boolean;
  hid?:             boolean;
  updater?:         boolean;
  crash?:           boolean;
}

export interface SplashConfig {
  /**
   * Path to an image displayed centred on the splash background — a static
   * PNG/JPEG/WebP/BMP, or an animated GIF (detected from the file
   * extension; no separate flag needed). The splash appears the instant
   * the app window opens — before the GPU backend or JS engine have
   * initialized — so it's shown via a small, separate native window first,
   * then handed off seamlessly once the real window is ready.
   */
  image?:      string;
  /** Hex background colour, e.g. '#1e1e2e'. Defaults to black. */
  background?: string;
  /**
   * Minimum display time in ms before `glyxWindow.hideSplash()` actually
   * dismisses the splash — `hideSplash()` is still the recommended way to
   * say "the app is ready" (e.g. after an initial data fetch); this only
   * sets a floor so a very fast-loading app doesn't flash the splash for a
   * single frame. If `hideSplash()` is never called at all, the splash is
   * dismissed automatically after a short safety-net timeout instead of
   * staying up indefinitely.
   */
  minimumMs?:  number;
  /**
   * Max fraction (0.0-1.0) of the smaller window dimension `image` may
   * occupy. Default 0.5 — keeps a full-bleed source image (e.g. an app
   * icon with no transparent margin) from filling the whole window and
   * swallowing `background`. Set closer to 1.0 for an image intentionally
   * designed as a full splash background.
   */
  imageScale?: number;
}

/**
 * Auto-updater target: where `updater.check()`/`updater.update()` look for
 * new GitHub Releases. Requires the `updater` capability to also be enabled.
 * Read at startup from `glyx.config.json` — this is app metadata, not a
 * capability toggle, so it lives here rather than under `capabilities`.
 */
export interface UpdaterConfig {
  /** GitHub organization or username. */
  owner:   string;
  /** Repository name. */
  repo:    string;
  /** Release asset filename prefix — matches `{binName}-{platform}`
   *  (`.exe` appended automatically on Windows), which is exactly what
   *  `glyx package` produces. */
  binName: string;
  /**
   * The Ed25519 public keys the app trusts for its own updates (made with `glyx keys new`; sign each release with `glyx keys sign`).
   * Set, an update must be signed by one of them and Glyx's own key is no longer accepted for this app. Left out: updates are checked
   * against Glyx's key.
   */
  publicKeys?: UpdatePublicKey[];
}

/** A public key an app trusts for its updates: hex or base64 of the 32 raw bytes `glyx keys new` prints. */
export interface UpdatePublicKey {
  /** A label for the key, shown in logs (for example `'2026'`). */
  id?: string;
  key: string;
}

export interface PluginConfig {
  /** Path to the plugin JS entry point (bundled at startup). */
  entry:         string;
  /** Optional namespace prefix for the plugin's exported commands. */
  name?:         string;
  /** Capabilities the plugin requires. */
  capabilities?: string[];
}

export interface DevConfig {
  entry?:   string;
  output?:  string;
  watch?:   string[];
  /** Enable the Chrome DevTools Protocol inspector in `glyx dev`.
   *  `true` uses the default port (9229). Pass a number to use a custom port.
   *  Equivalent to `glyx dev --inspect` on the command line. */
  inspect?: boolean | number;
}

export interface AppConfig {
  /** Publisher / company name. Used in installer metadata (NSIS, DMG). */
  publisher?:   string;
  /** Short description of the app. Shown in installer and OS app listings. */
  description?: string;
  /** App website URL, e.g. 'https://myapp.com'. Embedded in installer metadata. */
  website?:     string;
  /** Path to a license file (relative to project root), e.g. 'LICENSE.txt'.
   *  Included in the installation directory. */
  license?:     string;
}

/** Who may change the runtime's settings (`settings` in the app's `glyx.config`). */
export interface SettingsConfig {
  /**
   * Let the app's JavaScript change the few runtime settings marked for apps with `settings.set(...)`. Off by default: JavaScript can read
   * settings but not change them, and developer-only settings stay out of its reach either way.
   */
  allowJsChanges?: boolean;
  /** Settings, by name (`'render.labelCache'`), locked against every runtime change, DevTools included. */
  lock?: string[];
}

export interface GlyxConfig {
  /** Machine-readable app identifier. Used as the binary filename, installer slug,
   *  and bundle ID. No spaces — use hyphens, e.g. 'my-notes'. */
  name?:         string;
  /**
   * JsRuntime backend. Mutually exclusive — a build links exactly one.
   * - 'v8'      — default. Full-featured, larger binary (~58 MB floor).
   * - 'quickjs' — smaller binary (~3x), no JIT (suits mobile / size-constrained
   *               targets). See glyx_rough_docs/QUICKJS_PERFORMANCE_PLAN.md
   *               for the current perf/feature-parity tradeoffs.
   */
  engine?:       'v8' | 'quickjs';
  /** App version string, e.g. '1.2.0'. Exposed via updater.getVersion(). */
  version?:      string;
  /** Installer and store metadata (publisher, description, website, license). */
  app?:          AppConfig;
  window?:       WindowConfig;
  capabilities?: Capabilities;
  dev?:          DevConfig;
  /** Path to a PNG icon (512×512 or 1024×1024 recommended). */
  icon?:         string;
  /** Splash screen shown during JS startup. */
  splash?:       SplashConfig;
  /** Whether the app's JavaScript may change runtime settings, and which settings are locked. */
  settings?:     SettingsConfig;
  /** Auto-updater target repo. Requires `capabilities.updater: true` too. */
  updater?:      UpdaterConfig;
  /** JS plugin extensions. Each plugin's exported async functions are
   *  callable via backend.<name>.<fn>() from JS. */
  plugins?:      PluginConfig[];
  /** Preferred package manager. Auto-detected from lockfile when omitted. */
  packageManager?: 'npm' | 'pnpm' | 'yarn' | 'bun';
  /** ICU locales to bundle. Controls which locales `Intl.*` /
   *  `toLocaleString()` format correctly (numbers, dates, currency, plurals).
   *  Defaults to `['en']`. Glyx trims the bundled ICU data to just these
   *  languages at build time (`en` covers `en-GB` too), keeping packaged apps
   *  light: a language that is not listed is formatted and sorted the default
   *  way. English is always included. */
  locales?: string[];
  /**
   * Font files the app ships, so `fontFamily` can name them: `['assets/fonts/Inter.ttf']`, or objects with a `src`. Paths are
   * relative to the project; `glyx build` copies the files next to the binary. A file (`.ttf`, `.otf`, `.ttc`) is mapped, not read
   * whole, and registered under the family name inside it (the name your OS font viewer shows), so `fontFamily: 'Inter'` finds it;
   * list a family's bold and italic files too. An object entry can also give a `family` to register the file under instead of the name inside it
   * (`{ src: 'assets/fonts/Inter-Regular.ttf', family: 'Brand' }`, then `fontFamily: 'Brand'`). Fonts installed on the machine need no entry: `fontFamily: 'Cascadia Mono'` finds
   * them by name.
   */
  fonts?: (string | { src: string; family?: string })[];
}

/**
 * Define a Glyx app configuration with full TypeScript type safety.
 *
 * When executed by the Glyx CLI (`bun run glyx.config.ts`), this function
 * prints the resolved config as JSON to stdout, which the CLI reads and uses
 * for building, embedding, and runtime capability checks.
 *
 * @returns The config object (identical to input — useful for type inference).
 */
export function defineConfig(config: GlyxConfig): never {
  console.log(JSON.stringify(config));
  // Exit immediately so bun (v1.1+) does not treat the default-exported object
  // as a server config and attempt to call Bun.serve() on it.
  ;(globalThis as any).process?.exit(0) ?? (globalThis as any).Bun?.exit(0);
  throw new Error('unreachable');
}
