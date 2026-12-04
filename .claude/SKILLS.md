# Glyx Framework: Claude Code Skills

These skills help contributors work with the Glyx source code.
Run with `/add-binding`, `/add-capability-gate`, etc.

---

## /add-binding

Add a new JS-to-Rust binding. Every binding exists twice, once per JavaScript engine, plus a stub for V8 snapshots.

**Steps:**
1. **V8:** add the callback in `crates/glyx-runtime/src/bindings/bind_<area>.rs` (or `bind_core.rs`). Follow a nearby binding: read the arguments with `v8_arg_to_string(scope, &args, n)`, reach the runtime through `AsyncState` (`args.data()`), return a value or a promise (`make_promise`, `enqueue_completion`). Name it `__glyx_<name>`.
2. Register it in `crates/glyx-runtime/src/bindings/mod.rs` with `register!("__glyx_<name>", <callback>)`.
3. **QuickJS:** the same binding in `crates/glyx-runtime/src/quickjs_runtime.rs` (or the matching `quickjs_<area>.rs`): `globals.set("__glyx_<name>", Function::new(...))`. Both engines must expose it, or it works on one engine only.
4. **Snapshot stub:** add `globalThis.__glyx_<name> = ...` to the script in `crates/glyx-runtime/src/snapshot.rs` (see `/add-snapshot-stub`).
5. **JS wrapper:** `js/packages/@glyx/react/src/api/<area>.ts`, exported from `api/index.ts`. Check the binding exists first (`typeof __glyx_<name> === 'undefined'` then `_noBinding('<api>')`), so an older or leaner runner gives a clear error.
6. **Types:** `node scripts/gen-native-globals.mjs` rewrites `js/glyx-native.d.ts`; add the public type to `js/packages/@glyx/react/src/types.ts`.
7. If the binding needs a capability gate, see `/add-capability-gate`.
8. If it needs a Cargo feature (`fetch`, `shell`, ...): the prebuilt runners get the features listed under `apis` in `crates/glyx-runner/Cargo.toml`. A feature missing there means `binding not available` for every JS-only app.
9. Changelogs (`[Unreleased]` in `crates/glyx-core/CHANGELOG.md` and the package's `CHANGELOG.md`) and the docs page in the veloxkit-docs repo.

**Files:** `crates/glyx-runtime/src/bindings/`, `crates/glyx-runtime/src/quickjs_runtime.rs`, `crates/glyx-runtime/src/snapshot.rs`, `js/packages/@glyx/react/src/api/`

---

## /add-capability-gate

Gate an existing binding behind a capability declaration.

**Steps:**
1. Add the capability field to `crates/glyx-security/src/lib.rs` in the `Capabilities` struct (a `bool` for simple flags, or a nested struct for scoped ones), and to `is_valid_name` (and the lookup by name next to it) so the config accepts the key
2. Add a check method like `can_<name>(&self) -> bool`
3. In the binding (V8 and QuickJS), call it early and return an error naming the config key to add if denied
4. Add the field to `js/packages/@glyx/config/src/index.ts` (the `Capabilities` interface) and to `tools/vscode-glyx/schemas/glyx.config.schema.json`
5. Document it in `pages/docs/config/capabilities.mdx` (veloxkit-docs repo)

**Files:** `crates/glyx-security/src/lib.rs`, `js/packages/@glyx/config/src/index.ts`, `tools/vscode-glyx/schemas/glyx.config.schema.json`

---

## /run-tests

Run what CI runs.

```bash
# Rust: zero warnings in crates/ is the bar (CI fails on any `warning` line under crates/)
cargo check --workspace --exclude calculator --message-format short
cargo test -p glyx-security -p glyx-core -p glyx-runtime -p glyx-bundler

# V8 needs a prebuilt static library and can fail to build on a machine without it; QuickJS is the quick check
cargo check -p glyx-core -p glyx-runtime -p glyx-runner --no-default-features --features quickjs --message-format short
cargo test -p glyx-runtime --no-default-features --features quickjs

# JS: all packages, and the type checks CI runs before publishing
bun test js/packages scripts tools/glyx-devtools-ui
bun run typecheck
bun run types:build

# Single crate or package
cargo test -p glyx-security
cd js/packages/@glyx/react && bun test
```

Tests share one process, so a test file that leaves a ScrollView mounted or a key held can break a test in another file. CI runs the files in a different order from yours: give a test only the layout and state it needs.

---

## /add-snapshot-stub

Add a stub so a new `__glyx_*` binding works inside V8 snapshots (build-time JS execution, no native window).

**Location:** `crates/glyx-runtime/src/snapshot.rs`, the script returned by `create_stub_bindings_script()`

**Pattern:** add a line that sets `globalThis.__glyx_<name>` to a function returning a value (or a resolved promise) of the correct shape.

```js
// Example stub shapes
globalThis.__glyx_getScaleFactor = function() { return 1; };
globalThis.__glyx_my_binding = () => Promise.resolve({ path: '' });
```

**Rule:** The stub must return the same shape as the real binding. If the real binding returns `string`, the stub returns `''`. If it returns `{width, height}`, the stub returns `{width: 0, height: 0}`. Wrong shapes cause snapshot deserialization errors at startup.

---

## /add-docs

A change is not done until its docs are. The docs site is the veloxkit-docs repo (`pages/docs/`).

1. The API page (`pages/docs/apis/<name>.mdx`) and the capability entry (`config/capabilities.mdx`); `reference.mdx` is the one-table-per-API cheat sheet
2. The LLM files `public/llms.txt` and `public/llms-full.txt`, and the project skills a new app gets (`cmd_create.rs`, `skills_md_template`; the examples' `.claude/SKILLS.md` must match it, a test checks)
3. Changelog pages are generated: `bun scripts/gen-changelog.mjs` in veloxkit-docs
4. Check the front matter parses (a `description` containing `: ` must be quoted) and `bun scripts/check-links.mjs`
5. Search the docs for the old behaviour: "not yet", "planned", "not implemented", and any claim your change made false

---

## /explain-error

Common Glyx build and runtime errors:

**`LNK2038` (MSVC CRT mismatch)**
The project uses `/MT` (static CRT) throughout. A new dependency defaulting to `/MD` will cause this. Fix: vendor the crate and add `.static_crt(true)` to its build.rs MSVC branch. See `vendor/libmimalloc-sys/`.

**`CapabilityDenied` at runtime**
The JS code called a gated API but the capability is absent from `glyx.config.ts`. Add it to the `capabilities` block.

**`binding not available` / `__glyx_<name> binding is not available`**
The runner was built without that feature, or the binding was added for one engine only. Check `crates/glyx-runner/Cargo.toml` (`apis`), the QuickJS registration, and that the app is using a runner built from your change (the installed CLI and its cached runner under `~/.glyx/runners` are not your source tree).

**`snapshot deserialization failed`**
A `__glyx_*` binding was added without a matching stub in `snapshot.rs`. The V8 snapshot was built without it. Add the stub and rebuild (`glyx build` or `cargo run -p glyx-cli -- build`).

**`path not allowed by capability`**
An `fs.*` call used a path that doesn't match the declared `read`/`write`/`delete` globs. Widen the globs in `glyx.config.ts`, or use a `dialog` API to let the user pick a path (dialog results are pre-authorized).

**`plugin capability not granted`**
A plugin's `capabilities` array lists a capability not present in the app's top-level `capabilities`. Either grant it to the app or remove it from the plugin.
