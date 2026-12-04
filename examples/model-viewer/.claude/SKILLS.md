# Project Skills for Claude Code

These skills help Claude work with this Glyx app. Glyx draws its own UI (no browser, no DOM, no CSS strings): use the primitives from
`@glyx-dev/react`, and ask for native features through capabilities in `glyx.config.ts`.

## Commands

- `glyx dev` runs the app with hot reload; `glyx dev --devtools` also serves Glyx DevTools (use `glyx mcp` to let an agent look at the running app)
- `glyx check` type-checks a TypeScript project without building; `glyx test` runs the tests
- `glyx build` makes one self-contained binary; `glyx package` makes a distributable (add `--installer` for an installer)
- The project's package manager (npm, bun, pnpm or yarn) installs the packages; no Rust toolchain is needed unless the project was made with `--native`

## /add-capability

Add a new capability to this app.

1. Open `glyx.config.ts` and add the capability key to the `capabilities` block
2. For `fs`, add glob patterns to `read`, `write`, or `delete` arrays; `network` takes `allow: ['host', ...]`; running programs needs `shellExec: { allow: ['git', ...] }`
3. Import the API in your component: `import { fs, db, clipboard, shell, ... } from '@glyx-dev/react'`
4. Glyx enforces the capability at runtime: calls outside the declared globs, hosts or binaries are refused (`CapabilityDenied`)

Common capabilities: `fs`, `db`, `dialog`, `clipboard`, `notification`, `network`, `shellExec`, `audio`, `credentials`, `updater`, `tray`, `menubar`

## /scaffold-component

Create a new React component for this app.

1. Create the file in `src/components/` (JS-only) or `ui/components/` (native project); `.tsx` in a TypeScript project
2. Use `@glyx-dev/react` primitives: `View`, `Text`, `Pressable`, `ScrollView`, `TextInput`, `Image`
3. Use `@glyx-dev/design` for themed UI: `Button`, `Card`, `TextField`, `Modal`, `Alert`, `Tabs`
4. Style with object props (React Native-style, not CSS strings). Text must be inside `<Text>`

## /handle-display-scale

By default window size, layout and pointer positions are in **physical pixels**: on a 2x display a `width={300}` is half the size it has on a 1x display. The simple fix is `window: { units: 'logical' }` in `glyx.config.ts`: lengths, window size, `useWindowSize()` and pointer positions are then logical pixels, scaled to the display and drawn sharp. Try it on a 1x screen with `GLYX_SCALE_FACTOR=2`. Without it:

1. `const scale = useScaleFactor()` (from `@glyx-dev/react`) is 1 at 100%, 2 on a Retina or 200% display, and updates when the window moves to another display
2. Multiply lengths by it where the size should look the same everywhere: `width: 320 * scale`, `fontSize: 14 * scale`
3. `glyxWindow.getScaleFactor()` and `devicePixelRatio` read the same number outside React

## /run-a-program

Run a program from the app (needs `shellExec: { allow: ['ffmpeg'] }` in the config).

1. `await shell.run('git', ['status'])` waits and returns `{ stdout, stderr, exitCode }`; it is stopped after 30 s (`shell.run(bin, args, { timeoutMs })` changes that)
2. For long jobs use `const p = await shell.spawn('ffmpeg', [...])` and `for await (const line of p.lines())`, then `await p.wait()`; there is no 30 s limit
3. Arguments are an array and never go through a shell

## /scaffold-plugin

Add a JS plugin to extend this app with custom backend commands (`glyx generate plugin` writes the file).

1. Create `src/plugins/<name>.plugin.js`
2. Export async functions: they become `backend.<name>.<fn>()` in React
3. Register in `glyx.config.ts`: `plugins: [{ entry: 'src/plugins/<name>.plugin.js', name: '<name>', capabilities: [...] }]`
4. Plugins can use any capability their `capabilities` array declares (must be granted to the app too)

```js
// src/plugins/example.plugin.js
import { db } from '@glyx-dev/react'

export async function getAll() {
  return db.query('SELECT * FROM items ORDER BY created_at DESC')
}
```

## /explain-error

Common errors in Glyx apps:

**CapabilityDenied**: the JS code called a gated API but the capability is missing from `glyx.config.ts`.
Fix: add the capability key to the `capabilities` block.

**fs path not allowed**: the `fs.*` call used a path outside the declared globs.
Fix: widen the `read`/`write`/`delete` globs, or use `dialog.openFile()` (dialog results are pre-authorized).

**plugin capability not granted**: a plugin's `capabilities` array lists something the app hasn't declared.
Fix: add the capability to the app's top-level `capabilities` block first.

**`binding not available`** (for example from `fetch` or `shell.run`): the `glyx-runner` running the app was built without that feature. Runners
older than 0.2.2 have no `fetch`, `shell`, or updater. Fix: update the CLI (`npm i -g glyx-cli`); the next `glyx dev` or `glyx build` downloads the runner that matches it.

**Canvas ctx is null**: `canvasRef.current` is accessed before the `Canvas` mounts.
Fix: guard with `if (!ctx) return` inside the `useEffect`, or use the `_glyxOnMount` callback.

**Canvas3D draws nothing**: the prebuilt runner of 0.2.0 and 0.2.1 has no 3D renderer. Update the CLI (`npm i -g glyx-cli`); from 0.2.2 the runner includes it.
