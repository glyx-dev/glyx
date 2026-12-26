# Vendored crates

These directories contain **patched forks** of upstream crates. They are not
published to crates.io; the workspace `[patch.crates-io]` table in the root
`Cargo.toml` points consumers to these paths.

---

## vendor/vello

| | |
|---|---|
| **Upstream** | <https://github.com/linebender/vello> |
| **License** | Apache-2.0 OR MIT (files unchanged; see `vendor/vello/LICENSE-APACHE` and `vendor/vello/LICENSE-MIT`) |
| **Patch** | **Adaptive scratch buffers** (`src/adaptive.rs`, `Renderer::render_to_texture_adaptive`). Upstream sizes the bump-allocated buffers (lines, tiles, segments, per-tile command lists, ...) with constants "hand picked to accommodate the vello test scenes as well as paris-30k": about 165 MiB for every scene, and no recovery when a scene outgrows them (the counter readback exists only with `debug_layers`). Here the buffers start at ~5 MiB and grow on demand up to a 2x-upstream ceiling (still one 128 MiB storage binding), and shrink when demand stays 4x lower for 240 frames. On macOS every frame draws in one pass like upstream; frames that could outgrow the buffers (the first, a resize, a bigger scene, or after a late overflow) and every frame whose scene changed ask for their allocation counters to be read a frame later without waiting (about +0.2 ms/frame on an integrated GPU). The macOS default never blocks the UI thread: a frame that turns out not to have fit is grown with extra headroom and the next frame is correct, so the first frame, a resize, or a big jump in the scene can show a few frames with content missing before the counters catch up. `Renderer::needs_follow_up_frame` reports that such a frame was drawn; the shell wakes again and calls `Renderer::check_follow_up`, which reads the counters without drawing and asks for a second render only when the frame did not fit, so a static window cannot stay on an incomplete frame and a frame that fit is drawn once. On Windows and Linux risky frames instead wait for their counters before drawing (a short stall) and a pass that does not fit is discarded before anything is drawn and run again larger, so those frames are never wrong; that is the previous behaviour and is retained because the freeze mechanism is specific to AppKit's draw callback. Other changed frames are pipelined there too, and self-heal through the same follow-up. `Renderer::set_wait_for_counters(true/false)` switches either way, for tests and benchmarks. `adaptive::SyncPolicy` decides when a frame is risky: the first frame, a new output size, a scene above the last measured one by more than its allowed growth, or right after a late overflow. `GLYX_VELLO_FIXED_BUFFERS=1` (read in glyx-renderer) restores upstream's fixed sizes; `Renderer::set_adaptive_buffers(false)` does the same in code. The CPU pipeline (`use_cpu`) keeps upstream sizes. Tests: `adaptive::tests` (sizing and wait policy) and `crates/glyx-renderer/tests/vello_adaptive.rs` (the waiting path is pixel-identical to the fixed-size render for light, heavy, jump, more-area and gradual-scaling scenes; the non-blocking macOS path may be caught out for a few frames on a big jump but must keep catching up; needs a GPU, skips without one). Candidate for an upstream PR.<br><br>Also: Added `ResourcePool::trim()` → `WgpuEngine::trim_pool()` → `Renderer::trim_resources()`. Caps the GPU buffer pool to 4 buffers per size-class (`MAX_POOL_BUFS_PER_CLASS = 4`) so the pool stays bounded instead of growing without limit across frames. Called on focus-loss and occlusion.<br><br>Also: `Scene::append` keeps the target scene's pending `FORCE_NEXT_TRANSFORM` / `FORCE_NEXT_STYLE` flags. Upstream `vello_encoding` 0.9's `Encoding::append` overwrites them with the appended scene's. After text, appending a scene that encodes no transform (an empty cached fragment) made the next identity-transform draw inherit the text's transform, so it was drawn displaced. Candidate for an upstream fix.<br><br>Also: six `#[expect(...)]` lint expectations (`single_use_lifetimes` in `src/scene.rs`, `dead_code` in `src/lib.rs`) that this workspace's toolchain no longer triggers became `#[allow(...)]`, so a build prints no warnings for them. |
| **Patch** | **Bounded wait** (`Renderer::read_bump`, `Error::GpuTimeout`). The wait for the allocation counters is made in 50 ms slices with a 3 s limit: wgpu's Metal wait never returns for a command buffer that failed, which froze the app. |

---

## vendor/libmimalloc-sys

| | |
|---|---|
| **Upstream** | <https://github.com/purpleprotocol/mimalloc_rust> (`libmimalloc-sys` crate) |
| **License** | MIT (see `vendor/libmimalloc-sys/LICENSE.txt`) |
| **Patch** | Added `.static_crt(true)` to the MSVC branch of `build.rs`. Required because `rusty_v8` and other workspace crates link `/MT` (static CRT); the upstream crate defaults to `/MD`, causing `LNK2038` on Windows. No logic change — purely a build-flag addition. |

---

If you are contributing a patch that touches any of these crates, please note
the change here and, where appropriate, open a PR upstream so the patch can
eventually be dropped.
