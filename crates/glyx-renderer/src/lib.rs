//! glyx-renderer — Vello-based 2D rendering.
//!
//! ## Why FrameBuilder owns Scene (not borrows it)
//!
//! If FrameBuilder held &mut Scene from GlyxRenderer, that borrow would
//! keep &mut GlyxRenderer alive across the whole frame-build span.
//! Calling renderer.render_frame() while that borrow was live would be a
//! second &mut — rejected by the borrow checker as E0499.
//!
//! Fix: FrameBuilder owns its Scene value. begin_frame() moves a pre-reset
//! Scene out of the renderer; render_frame() moves it back via assignment.
//! Zero extra allocation — Scene's internal Vec buffers survive the move.

mod blit;
mod color_glyphs;
mod text_outline;
pub(crate) use blit::CachedBlit;
mod skia;
pub use skia::{TinySkiaFrame, TinySkiaRenderer};
#[cfg(target_os = "windows")]
mod direct2d;
#[cfg(target_os = "windows")]
pub use direct2d::{Direct2DFrame, Direct2DRenderer};
#[cfg(all(target_os = "windows", feature = "canvas3d"))]
mod direct2d_3d_bridge;
#[cfg(all(target_os = "windows", feature = "canvas3d"))]
pub use direct2d_3d_bridge::Direct2DGpuBridge;

use std::path::PathBuf;
use thiserror::Error;
use glyx_gpu::GpuContext;
use vello::{
    kurbo::{Affine, Circle, Line, Point, RoundedRect, Stroke},
    peniko::{Brush, Color, Fill, ImageBrushRef, ImageData, ImageQuality},
    AaConfig, Renderer, RendererOptions,
};
pub use vello::kurbo;
pub use vello::peniko;
pub use vello::Scene;
pub use vello::FollowUp;

#[derive(Debug, Error)]
pub enum RendererError {
    #[error("Failed to create Vello renderer: {0}")]
    Init(String),
    #[error("Render error: {0}")]
    Render(String),
}

pub mod colors {
    use vello::peniko::Color;
    pub const BRAND_GREEN:  Color = Color::from_rgba8(0x00, 0xA8, 0x78, 0xFF);
    pub const BACKGROUND:   Color = Color::from_rgba8(0x14, 0x14, 0x1A, 0xFF);
    pub const TEXT_PRIMARY: Color = Color::from_rgba8(0xF0, 0xF0, 0xF2, 0xFF);
    pub const TEXT_MUTED:   Color = Color::from_rgba8(0x88, 0x88, 0x99, 0xFF);
}


// ── Render target ─────────────────────────────────────────────────────────────

struct RenderTarget {
    // `texture` is never read by CPU code but must be kept alive because
    // `view` holds an internal reference into it on the GPU side.
    #[allow(dead_code)]
    texture: wgpu::Texture,
    view:    wgpu::TextureView,
    width:   u32,
    height:  u32,
}

impl RenderTarget {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label:           Some("vello-target"),
            size:            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count:    1,
            dimension:       wgpu::TextureDimension::D2,
            format:          wgpu::TextureFormat::Rgba8Unorm,
            usage:           wgpu::TextureUsages::STORAGE_BINDING
                           | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats:    &[],
        });
        let view = texture.create_view(&Default::default());
        Self { texture, view, width, height }
    }

    fn needs_resize(&self, w: u32, h: u32) -> bool {
        self.width != w || self.height != h
    }
}

// ── GlyxRenderer ─────────────────────────────────────────────────────────────

pub struct GlyxRenderer {
    renderer: Renderer,
    /// wgpu 29 built-in blit helper — replaces the hand-rolled BlitPipeline.
    blit:     wgpu::util::TextureBlitter,
    target:   RenderTarget,
    /// Swapped into FrameBuilder each frame and back on render_frame.
    /// Kept here so its Vec allocations survive across frames.
    scene:    Scene,
    /// `scene` under the frame's scale (`window.units: 'logical'`), rebuilt each frame; unused at scale 1.
    scaled_scene: Scene,
    /// Colour glyphs (emoji) rasterized so far; moved into the FrameBuilder with the scene and back.
    color_glyphs: color_glyphs::ColorGlyphCache,
    /// Window background color — clears the surface each frame.
    /// Set from `window.background` in glyx.config.json; defaults to
    /// the Glyx dark background so the window is never a blank white flash.
    pub background_color: vello::peniko::Color,
    /// Wgpu pipeline cache — holds compiled Vello shader bytecode across runs.
    ///
    /// wgpu::PipelineCache is Arc-backed and Clone.  We keep a clone here
    /// so that after Renderer::new() finishes compiling all shaders (using its
    /// own clone), this handle can call get_data() to retrieve the bytecode
    /// and persist it to disk for the next launch.
    ///
    /// Currently effective only on Vulkan; on DX12/Metal the driver manages
    /// its own cache automatically, so this is a no-op on those backends.
    pipeline_cache: Option<wgpu::PipelineCache>,
}

impl GlyxRenderer {
    pub fn new(gpu: &GpuContext, use_cpu: bool) -> Result<Self, RendererError> {
        if use_cpu {
            log::warn!("glyx-renderer: CPU rendering active.");
        }

        // ── Pipeline cache ────────────────────────────────────────────────
        // Load previously saved shader bytecode from disk.  Only available on
        // Vulkan (wgpu 29); DX12 and Metal manage their own caches internally.
        // The device must have been created with Features::PIPELINE_CACHE —
        // glyx-gpu enables it only when the adapter advertises support.
        //
        // SAFETY: fallback:true means stale or incompatible data is silently
        // discarded — we never crash even if the cache file is corrupt.
        let pipeline_cache: Option<wgpu::PipelineCache> =
            if gpu.device.features().contains(wgpu::Features::PIPELINE_CACHE) {
                Self::pipeline_cache_path().map(|path| {
                    let seed = std::fs::read(&path).ok();
                    let cache = unsafe {
                        gpu.device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                            label:    Some("glyx-pipeline-cache"),
                            data:     seed.as_deref(),
                            fallback: true,
                        })
                    };
                    if seed.is_some() {
                        log::debug!("glyx-renderer: pipeline cache loaded from {:?}", path);
                    }
                    cache
                })
            } else {
                None
            };

        let renderer = Renderer::new(&gpu.device, RendererOptions {
            use_cpu,
            antialiasing_support: vello::AaSupport::area_only(),
            num_init_threads:     std::num::NonZeroUsize::new(1),
            // Pass a clone so Vello uses the same underlying GPU cache object.
            // Our `pipeline_cache` field retains a handle for get_data() + save.
            pipeline_cache:       pipeline_cache.clone(),
        }).map_err(|e| RendererError::Init(e.to_string()))?;
        // Vello's scratch buffers are sized from the scene (a few MiB for a window of
        // UI, grown on demand) instead of upstream's fixed ~165 MiB.
        // The `render.vulloFixedBuffers` setting (GLYX_VELLO_FIXED_BUFFERS) goes back to the fixed sizes, to rule the change
        // out when something looks wrong and to compare memory.
        let mut renderer = renderer;
        if glyx_settings::global().bool("render.vulloFixedBuffers") {
            renderer.set_adaptive_buffers(false);
            log::info!("glyx-renderer: Vello scratch buffers fixed at upstream sizes (GLYX_VELLO_FIXED_BUFFERS)");
        }

        // Pipeline format must match the raw (non-sRGB) view render_frame blits
        // into below — Vello's output is already final-encoded bytes, and a
        // pipeline built against the sRGB surface format would double-encode
        // them again on write. See `GpuContext::surface_format_raw`.
        let blit   = wgpu::util::TextureBlitter::new(&gpu.device, gpu.surface_format_raw());
        let target = RenderTarget::new(&gpu.device, gpu.width().max(1), gpu.height().max(1));

        Ok(Self {
            renderer, blit, target,
            scene: Scene::new(),
            scaled_scene: Scene::new(),
            color_glyphs: color_glyphs::ColorGlyphCache::new(),
            background_color: colors::BACKGROUND,
            pipeline_cache,
        })
    }

    /// Return the platform-specific path for the shader pipeline cache file.
    fn pipeline_cache_path() -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        let base = std::env::var("LOCALAPPDATA").ok().map(PathBuf::from)?;

        #[cfg(not(target_os = "windows"))]
        let base = {
            let xdg  = std::env::var("XDG_CACHE_HOME").ok().map(PathBuf::from);
            let home = std::env::var("HOME").ok().map(|h| PathBuf::from(h).join(".cache"));
            xdg.or(home)?
        };

        let dir = base.join("glyx");
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir.join("pipeline_cache.bin"))
    }

    /// Persist the compiled shader pipeline cache to disk.
    ///
    /// Call once after the first successful frame render.  Subsequent launches
    /// will load this file and skip shader recompilation.
    /// Vello derives dimensions from the GpuContext in `render_frame` — no stored
    /// w/h to sync.  Present only to satisfy the `AnyRenderer::notify_resize` API.
    pub fn notify_resize(&mut self, _w: u32, _h: u32) {}

    /// Release all pooled Vello GPU compute buffers (~100–170 MB on iGPU).
    ///
    /// Call this when the window is minimised or occluded.  Buffers are
    /// reallocated lazily on the next rendered frame.
    pub fn trim_resources(&mut self) {
        self.renderer.trim_resources();
    }

    pub fn try_save_pipeline_cache(&self) {
        let Some(ref cache) = self.pipeline_cache else { return };
        let Some(data)      = cache.get_data()     else { return };
        let Some(path)      = Self::pipeline_cache_path() else { return };
        match std::fs::write(&path, &data) {
            Ok(_)  => log::debug!("glyx-renderer: pipeline cache saved ({} bytes)", data.len()),
            Err(e) => log::warn!("glyx-renderer: failed to save pipeline cache: {e}"),
        }
    }

    /// Whether the last frame may be incomplete until its counters are read.
    ///
    /// Vello asks for its allocation counters on every changed scene and on
    /// frames that could outgrow the scratch buffers (first frame, resize, bigger
    /// scene). On macOS those are drawn without waiting; on Windows and Linux the
    /// risky ones wait before drawing and only the other changed frames are
    /// pipelined. A pipelined frame reports a follow-up: the shell wakes again and
    /// calls [`GlyxRenderer::check_follow_up`], which reads the counters without
    /// drawing and asks for a second render only if the frame did not fit.
    pub fn needs_follow_up_frame(&self) -> bool {
        self.renderer.needs_follow_up_frame()
    }

    /// Settle a frame [`GlyxRenderer::needs_follow_up_frame`] reported, without
    /// drawing or waiting: see [`vello::Renderer::check_follow_up`].
    pub fn check_follow_up(&mut self, device: &wgpu::Device) -> FollowUp {
        self.renderer.check_follow_up(device)
    }

    /// Start a new frame.
    ///
    /// Moves the renderer's cached Scene (reset) into the returned FrameBuilder.
    /// No lifetime on FrameBuilder — the caller is free to call render_frame
    /// without any borrow conflict.
    pub fn begin_frame(&mut self) -> FrameBuilder {
        self.scene.reset();
        // Move scene out; render_frame puts it back.
        let scene = std::mem::replace(&mut self.scene, Scene::new());
        FrameBuilder { scene, ui_scale: 1.0, color_glyphs: std::mem::replace(&mut self.color_glyphs, color_glyphs::ColorGlyphCache::new()), blend_open: false }
    }

    /// Submit the frame to the GPU.
    ///
    /// Takes frame by value, moves its Scene back into self, then renders.
    pub fn render_frame(
        &mut self,
        gpu:     &GpuContext,
        texture: &wgpu::SurfaceTexture,
        frame:   FrameBuilder,
    ) -> Result<(), RendererError> {
        // Reclaim the scene the caller drew into.
        let ui_scale = frame.ui_scale;
        self.scene = frame.scene;
        self.color_glyphs = frame.color_glyphs;

        let w = gpu.width().max(1);
        let h = gpu.height().max(1);

        if self.target.needs_resize(w, h) {
            self.target = RenderTarget::new(&gpu.device, w, h);
        }

        // The scene is in layout units; with logical pixels the GPU draws it scaled (vector glyphs and shapes stay sharp).
        let scene_to_draw: &Scene = if ui_scale != 1.0 {
            self.scaled_scene.reset();
            self.scaled_scene.append(&self.scene, Some(Affine::scale(ui_scale)));
            &self.scaled_scene
        } else {
            &self.scene
        };
        self.renderer.render_to_texture(
            &gpu.device, &gpu.queue, scene_to_draw, &self.target.view,
            &vello::RenderParams {
                base_color:          self.background_color,
                width:               w,
                height:              h,
                antialiasing_method: AaConfig::Area,
            },
        ).map_err(|e| {
            if matches!(e, vello::Error::GpuTimeout) { gpu.mark_hung(); }
            RendererError::Render(e.to_string())
        })?;

        // Raw (non-sRGB) view: Vello's compute pass already wrote final,
        // correctly gamma-encoded bytes into `self.target` — blitting through
        // the surface's default (sRGB) view would trigger a second, unwanted
        // linear→sRGB encode on store, washing everything out. See
        // `GpuContext::surface_format_raw`.
        let surface_view = texture.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(gpu.surface_format_raw()),
            ..Default::default()
        });
        let mut enc = gpu.device.create_command_encoder(
            &wgpu::CommandEncoderDescriptor { label: Some("blit") });
        self.blit.copy(&gpu.device, &mut enc, &self.target.view, &surface_view);
        gpu.queue.submit([enc.finish()]);

        Ok(())
    }

    /// Re-blit the previously rendered frame to the surface **without** running
    /// any Vello compute passes.
    ///
    /// When neither the scene nor the dev overlay changed, this saves all 35
    /// GPU compute dispatches (Vello's full path-rendering pipeline) and
    /// replaces them with a single cheap texture copy.
    ///
    /// # Safety
    /// Only valid after at least one successful `render_frame()` call — the
    /// internal `RenderTarget` must already contain a rendered frame.
    pub fn blit_cached_frame(
        &self,
        gpu:     &GpuContext,
        texture: &wgpu::SurfaceTexture,
    ) -> Result<(), RendererError> {
        // Raw (non-sRGB) view — see the comment in render_frame above.
        let surface_view = texture.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(gpu.surface_format_raw()),
            ..Default::default()
        });
        let mut enc = gpu.device.create_command_encoder(
            &wgpu::CommandEncoderDescriptor { label: Some("blit-cached") });
        self.blit.copy(&gpu.device, &mut enc, &self.target.view, &surface_view);
        gpu.queue.submit([enc.finish()]);
        Ok(())
    }
}

// ── FrameBuilder ──────────────────────────────────────────────────────────────

/// Accumulates draw commands for one frame.
///
/// No lifetime parameter — owns its Scene outright.  This is what lets
/// glyx-core hold the builder and call renderer.render_frame() on the same
/// renderer without a double-borrow error.
pub struct FrameBuilder {
    pub(crate) scene: Scene,
    /// Physical pixels per unit of the coordinates drawn into `scene` (see `AnyFrame::set_ui_scale`): the finished scene is scaled by it.
    pub(crate) ui_scale: f64,
    color_glyphs: color_glyphs::ColorGlyphCache,
    /// A blend layer opened by `set_blend` and not yet closed.
    blend_open: bool,
}

/// How a canvas draw combines with what is already there (the canvas's `globalCompositeOperation`). Only the
/// Vello and tiny-skia backends apply it; Direct2D draws source-over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BlendKind {
    #[default]
    SourceOver,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    Difference,
    Exclusion,
    /// Erases what it covers.
    DestinationOut,
}

impl BlendKind {
    /// From the canvas command's `mode` byte (anything unknown is source-over).
    pub fn from_u8(mode: u8) -> Self {
        match mode {
            1 => Self::Multiply, 2 => Self::Screen, 3 => Self::Overlay, 4 => Self::Darken,
            5 => Self::Lighten, 6 => Self::Difference, 7 => Self::Exclusion, 8 => Self::DestinationOut,
            _ => Self::SourceOver,
        }
    }
}

impl FrameBuilder {
    pub fn fill_rounded_rect(&mut self, x: f64, y: f64, w: f64, h: f64,
                              radius: f64, color: Color) {
        let rect = RoundedRect::new(x, y, x + w, y + h, radius);
        self.scene.fill(Fill::NonZero, Affine::IDENTITY, &Brush::Solid(color), None, &rect);
    }

    pub fn fill_rounded_rect_with_brush(&mut self, x: f64, y: f64, w: f64, h: f64,
                                         radius: f64, brush: &Brush) {
        let rect = RoundedRect::new(x, y, x + w, y + h, radius);
        self.scene.fill(Fill::NonZero, Affine::IDENTITY, brush, None, &rect);
    }

    pub fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64, color: Color) {
        self.fill_rounded_rect(x, y, w, h, 0.0, color);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stroke_rounded_rect(&mut self, x: f64, y: f64, w: f64, h: f64,
                                radius: f64, stroke_width: f64, color: Color) {
        let rect   = RoundedRect::new(x, y, x + w, y + h, radius);
        let stroke = Stroke::new(stroke_width);
        self.scene.stroke(&stroke, Affine::IDENTITY, &Brush::Solid(color), None, &rect);
    }

    /// Draw shaped text with its top-left corner at `(x, y)`.
    ///
    /// Use `layout.ascent()` (not `layout.height()`) for vertical centering:
    ///
    ///   let ty = box_top + (box_height - label.ascent() as f64) / 2.0;
    ///   frame.draw_text(&label, tx, ty, color);
    ///
    /// height() includes invisible inter-line leading; ascent() is the visual
    /// cap-height from the layout top to the baseline.
    pub fn draw_text(&mut self, layout: &glyx_text::TextLayout,
                     x: f64, y: f64, color: Color) {
        self.draw_text_transformed(layout, Affine::translate(vello::kurbo::Vec2::new(x, y)), color);
    }

    /// `draw_text` under any transform (rotation, scale, skew): `transform` maps the layout's own space (origin at its
    /// top-left) to the window.
    pub fn draw_text_transformed(&mut self, layout: &glyx_text::TextLayout, base: Affine, color: Color) {
        for line in layout.inner.lines() {
            for item in line.items() {
                let parley::layout::PositionedLayoutItem::GlyphRun(gr) = item else {
                    continue;
                };
                let run  = gr.run();
                // vello 0.9 and parley 0.10 both use FontData from
                // linebender_resource_handle — pass directly, no bridge needed.
                let font = run.font();
                let size = run.font_size();
                let baseline = gr.baseline() as f64;
                let run_off  = gr.offset()   as f64;

                let transform = base * Affine::translate(
                    vello::kurbo::Vec2::new(run_off, baseline)
                );

                // parley 0.8+ uses Y-down convention (same as vello) — no negation needed.
                let mut glyphs: Vec<(vello::Glyph, f32)> = gr.glyphs()
                    .map(|g| (vello::Glyph { id: g.id as u32, x: g.x, y: g.y }, g.advance))
                    .collect();

                if glyphs.is_empty() { continue; }

                // Some fonts / Parley configurations return all glyph x values
                // as 0.0 (relying on advance widths for layout instead of
                // explicit positions). When that happens, reconstruct positions
                // from the raw advances. We deliberately do NOT scale by
                // layout.width() because that value excludes trailing spaces,
                // which would shift earlier characters when a space is typed.
                if glyphs.len() > 1 {
                    let all_zero = glyphs.iter().all(|(g, _)| g.x.abs() < 0.001);
                    if all_zero {
                        let mut cursor = 0.0f32;
                        for (g, adv) in glyphs.iter_mut() {
                            g.x = cursor;
                            cursor += adv.max(0.0);
                        }
                    }
                }

                // A colour font (an emoji): its colour glyphs are drawn as images, in their own colours, and left out of the glyph run.
                if skia::color_emoji_enabled() && self.color_glyphs.font_has_color(&font, size) {
                    let mut kept = Vec::with_capacity(glyphs.len());
                    for (g, adv) in glyphs.drain(..) {
                        match self.color_glyphs.glyph(&font, size, g.id as u16) {
                            Some(cg) => {
                                let at = transform * Affine::translate(vello::kurbo::Vec2::new(g.x as f64 + cg.left as f64, g.y as f64 - cg.top as f64));
                                self.scene.draw_image(ImageBrushRef::from(&cg.image).with_quality(ImageQuality::High), at);
                            }
                            None => kept.push((g, adv)),
                        }
                    }
                    glyphs = kept;
                    if glyphs.is_empty() { continue; }
                }

                self.scene
                    .draw_glyphs(&font)
                    .font_size(size)
                    .transform(transform)
                    .normalized_coords(run.normalized_coords())
                    .brush(&Brush::Solid(color))
                    .draw(Fill::NonZero, glyphs.into_iter().map(|(g, _)| g));
            }
        }
    }

    pub fn draw_image(&mut self, image: &ImageData, x: f64, y: f64, w: f64, h: f64) {
        if image.width == 0 || image.height == 0 {
            return;
        }
        let sx = w / image.width as f64;
        let sy = h / image.height as f64;
        let transform = Affine::new([sx, 0.0, 0.0, sy, x, y]);
        self.draw_image_with_transform(image, transform);
    }

    pub fn draw_image_with_transform(&mut self, image: &ImageData, transform: Affine) {
        let brush = ImageBrushRef::from(image).with_quality(ImageQuality::High);
        self.scene.draw_image(brush, transform);
    }

    /// Borrow the inner scene mutably — used for advanced operations like
    /// sub-scene rendering with a transform.
    pub fn scene_mut(&mut self) -> &mut Scene {
        &mut self.scene
    }

    /// Swap out the inner scene for a new one and return the old one.
    pub fn replace_scene(&mut self, new: Scene) -> Scene {
        std::mem::replace(&mut self.scene, new)
    }

    /// Push a rectangular clip layer.  All drawing until the matching
    /// `pop_layer` call is clipped to the rectangle `(x, y, x+w, y+h)`.
    pub fn push_layer(&mut self, x: f64, y: f64, w: f64, h: f64) {
        use vello::kurbo::Rect;
        let rect = Rect::new(x, y, x + w, y + h);
        self.scene.push_layer(
            Fill::NonZero,
            vello::peniko::Mix::Normal,
            1.0,
            Affine::IDENTITY,
            &rect,
        );
    }

    /// Clip everything until the matching `pop_layer` to the shape of closed polygons (even-odd or non-zero).
    pub fn push_clip_contours(&mut self, contours: &[Vec<f32>], even_odd: bool) {
        let mut path = vello::kurbo::BezPath::new();
        for c in contours.iter().filter(|c| c.len() >= 6) {
            path.move_to((c[0] as f64, c[1] as f64));
            for p in c[2..].chunks_exact(2) { path.line_to((p[0] as f64, p[1] as f64)); }
            path.close_path();
        }
        let rule = if even_odd { Fill::EvenOdd } else { Fill::NonZero };
        if path.elements().is_empty() {
            // Nothing to show through: clip everything away (and keep the layers balanced).
            self.push_layer(0.0, 0.0, 0.0, 0.0);
            return;
        }
        self.scene.push_layer(rule, vello::peniko::Mix::Normal, 1.0, Affine::IDENTITY, &path);
    }

    pub fn push_rounded_layer(&mut self, x: f64, y: f64, w: f64, h: f64, radius: f64) {
        let rect = RoundedRect::new(x, y, x + w, y + h, radius);
        self.scene.push_layer(
            Fill::NonZero,
            vello::peniko::Mix::Normal,
            1.0,
            Affine::IDENTITY,
            &rect,
        );
    }

    /// Push a rectangular clip layer with a per-layer alpha (opacity).
    pub fn push_layer_with_alpha(&mut self, x: f64, y: f64, w: f64, h: f64, alpha: f32) {
        use vello::kurbo::Rect;
        let rect = Rect::new(x, y, x + w, y + h);
        self.scene.push_layer(
            Fill::NonZero,
            vello::peniko::Mix::Normal,
            alpha,
            Affine::IDENTITY,
            &rect,
        );
    }

    /// Pop the most recently pushed clip layer.
    pub fn pop_layer(&mut self) {
        self.scene.pop_layer();
    }

    pub fn append_scene(&mut self, other: &Scene, transform: Option<Affine>) {
        self.scene.append(other, transform);
    }

    pub fn fill_circle(&mut self, cx: f64, cy: f64, r: f64, color: Color) {
        let c = Circle::new(Point::new(cx, cy), r);
        self.scene.fill(vello::peniko::Fill::NonZero, Affine::IDENTITY, &Brush::Solid(color), None, &c);
    }

    pub fn stroke_circle(&mut self, cx: f64, cy: f64, r: f64, width: f64, color: Color) {
        let c      = Circle::new(Point::new(cx, cy), r);
        let stroke = Stroke::new(width);
        self.scene.stroke(&stroke, Affine::IDENTITY, &Brush::Solid(color), None, &c);
    }

    pub fn stroke_line(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64, color: Color) {
        let line   = Line::new(Point::new(x0, y0), Point::new(x1, y1));
        let stroke = Stroke::new(width);
        self.scene.stroke(&stroke, Affine::IDENTITY, &Brush::Solid(color), None, &line);
    }

    /// Fill a polygon from a flat `[x0,y0,x1,y1,…]` point list (auto-closed).
    pub fn fill_path(&mut self, pts: &[f32], color: Color) {
        let Some(path) = bez_path(pts, true) else { return };
        self.scene.fill(vello::peniko::Fill::NonZero, Affine::IDENTITY, &Brush::Solid(color), None, &path);
    }

    /// Fill several closed polygons together (shapes with holes), with any brush.
    pub fn fill_contours(&mut self, contours: &[Vec<f32>], brush: &Brush, even_odd: bool) {
        let mut path = vello::kurbo::BezPath::new();
        for c in contours.iter().filter(|c| c.len() >= 6) {
            path.move_to((c[0] as f64, c[1] as f64));
            for p in c[2..].chunks_exact(2) { path.line_to((p[0] as f64, p[1] as f64)); }
            path.close_path();
        }
        if path.elements().is_empty() { return; }
        let rule = if even_odd { vello::peniko::Fill::EvenOdd } else { vello::peniko::Fill::NonZero };
        self.scene.fill(rule, Affine::IDENTITY, brush, None, &path);
    }

    /// Composite what is drawn next with `kind` instead of source-over: a layer with that blend mode is opened
    /// over everything and closed by the next call (so callers close it before popping any layer opened later,
    /// and before the frame ends). `SourceOver` just closes it.
    pub fn set_blend(&mut self, kind: BlendKind) {
        use vello::peniko::{BlendMode, Compose, Mix};
        if self.blend_open { self.scene.pop_layer(); self.blend_open = false; }
        let mode = match kind {
            BlendKind::SourceOver => return,
            BlendKind::Multiply => BlendMode::new(Mix::Multiply, Compose::SrcOver),
            BlendKind::Screen => BlendMode::new(Mix::Screen, Compose::SrcOver),
            BlendKind::Overlay => BlendMode::new(Mix::Overlay, Compose::SrcOver),
            BlendKind::Darken => BlendMode::new(Mix::Darken, Compose::SrcOver),
            BlendKind::Lighten => BlendMode::new(Mix::Lighten, Compose::SrcOver),
            BlendKind::Difference => BlendMode::new(Mix::Difference, Compose::SrcOver),
            BlendKind::Exclusion => BlendMode::new(Mix::Exclusion, Compose::SrcOver),
            BlendKind::DestinationOut => BlendMode::new(Mix::Normal, Compose::DestOut),
        };
        let everything = vello::kurbo::Rect::new(-1.0e5, -1.0e5, 1.0e5, 1.0e5);
        self.scene.push_layer(vello::peniko::Fill::NonZero, mode, 1.0, Affine::IDENTITY, &everything);
        self.blend_open = true;
    }

    /// `draw_image_with_transform` at `alpha` opacity (0 to 1).
    pub fn draw_image_alpha(&mut self, image: &ImageData, transform: Affine, alpha: f32) {
        let mut brush = ImageBrushRef::from(image).with_quality(ImageQuality::High);
        brush.sampler.alpha = alpha.clamp(0.0, 1.0);
        self.scene.draw_image(brush, transform);
    }

    /// `fill_path` with any brush (a linear gradient for chart area fills).
    pub fn fill_path_with_brush(&mut self, pts: &[f32], brush: &Brush) {
        let Some(path) = bez_path(pts, true) else { return };
        self.scene.fill(vello::peniko::Fill::NonZero, Affine::IDENTITY, brush, None, &path);
    }

    /// Stroke a polyline from a flat point list; `closed` joins last→first.
    pub fn stroke_path(&mut self, pts: &[f32], width: f64, closed: bool, color: Color) {
        let Some(path) = bez_path(pts, closed) else { return };
        self.scene.stroke(&Stroke::new(width), Affine::IDENTITY, &Brush::Solid(color), None, &path);
    }
}

/// Build a kurbo `BezPath` from a flat `[x,y,…]` list. `None` if < 2 points.
fn bez_path(pts: &[f32], close: bool) -> Option<vello::kurbo::BezPath> {
    if pts.len() < 4 { return None; }
    let mut p = vello::kurbo::BezPath::new();
    p.move_to((pts[0] as f64, pts[1] as f64));
    let mut i = 2;
    while i + 1 < pts.len() {
        p.line_to((pts[i] as f64, pts[i + 1] as f64));
        i += 2;
    }
    if close { p.close_path(); }
    Some(p)
}

// ── BackendKind ───────────────────────────────────────────────────────────────

/// Which rendering backend to create.
///
/// Resolved from `RenderMode` in glyx-core before calling `AnyRenderer::new`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Vello GPU compute shaders (`use_cpu = false`) or Cranelift CPU path (`true`).
    Vello { use_cpu: bool },
    /// tiny-skia pure-CPU rasterizer — no GPU compute, ~8 MB RAM.
    TinySkia,
    /// Direct2D (Windows only, experimental — see `glyx_shell::RenderMode::Direct2D`).
    /// Phase 0: routes to `AnyRenderer::TinySkia` as a placeholder until the real
    /// backend lands (glyx-renderer/src/direct2d.rs, not yet implemented).
    Direct2D,
}

// ── AnyFrame ──────────────────────────────────────────────────────────────────

/// Backend-agnostic frame accumulator.
pub enum AnyFrame {
    Vello(FrameBuilder),
    TinySkia(TinySkiaFrame),
    #[cfg(target_os = "windows")]
    Direct2D(Direct2DFrame),
}

impl AnyFrame {
    /// Whether this backend supports Vello per-leaf scene-fragment caching.
    ///
    /// Returns `false` for non-Vello backends — callers must skip
    /// `replace_scene` / `append_scene` paths to avoid blank draws.
    pub fn supports_caching(&self) -> bool {
        matches!(self, AnyFrame::Vello(_))
    }

    /// Whether this frame repaints only part of the window (only the CPU renderer does).
    pub fn is_partial(&self) -> bool {
        matches!(self, AnyFrame::TinySkia(f) if f.is_partial() && f.is_untransformed())
    }

    /// Blits premultiplied RGBA8 pixels at whole-pixel `(x, y)`. `false` when this backend cannot (only the CPU renderer can).
    pub fn draw_premul_pixels(&mut self, px: &[u8], w: u32, h: u32, x: i32, y: i32) -> bool {
        match self {
            AnyFrame::TinySkia(f) => { f.draw_premul_pixels(px, w, h, x, y); true }
            _ => false,
        }
    }

    /// Tell the frame how many physical pixels one unit of the coordinates it is given covers (`window.units: 'logical'`: the display's scale
    /// factor; otherwise 1, which changes nothing). Call once, right after `begin_frame`.
    ///
    /// Each backend applies it where it is cheapest and crispest: Vello scales the finished scene (vector glyphs), Direct2D starts from a scale
    /// transform (DirectWrite draws vector glyphs), and the CPU renderer multiplies the geometry and rasterizes glyphs at the physical size,
    /// so its whole-pixel fast paths, glyph cache and partial repaint stay as they are.
    pub fn set_ui_scale(&mut self, scale: f64) {
        match self {
            AnyFrame::Vello(f)    => f.ui_scale = scale,
            AnyFrame::TinySkia(f) => f.set_ui_scale(scale),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.set_ui_scale(scale),
        }
    }

    /// The factor the coordinates passed to the drawing methods are multiplied by here: the CPU renderer's scale, 1 for the other backends
    /// (they apply theirs elsewhere).
    fn s(&self) -> f64 {
        match self {
            AnyFrame::TinySkia(f) => f.ui_scale(),
            _ => 1.0,
        }
    }

    /// Whether a box lies wholly outside the area this frame repaints (only
    /// the CPU renderer redraws part of the window), so a drawing there can
    /// be skipped before any of its geometry is built.
    pub fn is_outside_damage(&self, x: f64, y: f64, w: f64, h: f64) -> bool {
        let s = self.s();
        match self {
            AnyFrame::TinySkia(f) => f.is_outside_damage(x * s, y * s, w * s, h * s),
            _ => false,
        }
    }

    pub fn fill_rounded_rect(&mut self, x: f64, y: f64, w: f64, h: f64,
                              radius: f64, color: Color) {
        let s = self.s();
        let (x, y, w, h, radius) = (x * s, y * s, w * s, h * s, radius * s);
        match self {
            AnyFrame::Vello(f)    => f.fill_rounded_rect(x, y, w, h, radius, color),
            AnyFrame::TinySkia(f) => f.fill_rounded_rect(x, y, w, h, radius, color),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.fill_rounded_rect(x, y, w, h, radius, color),
        }
    }

    pub fn fill_rounded_rect_with_brush(&mut self, x: f64, y: f64, w: f64, h: f64,
                                         radius: f64, brush: &Brush) {
        let s = self.s();
        let (x, y, w, h, radius) = (x * s, y * s, w * s, h * s, radius * s);
        let scaled;
        let brush = if s == 1.0 { brush } else { scaled = scale_brush(brush, s); &scaled };
        match self {
            AnyFrame::Vello(f)    => f.fill_rounded_rect_with_brush(x, y, w, h, radius, brush),
            AnyFrame::TinySkia(f) => f.fill_rounded_rect_with_brush(x, y, w, h, radius, brush),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.fill_rounded_rect_with_brush(x, y, w, h, radius, brush),
        }
    }

    pub fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64, color: Color) {
        let s = self.s();
        let (x, y, w, h) = (x * s, y * s, w * s, h * s);
        match self {
            AnyFrame::Vello(f)    => f.fill_rect(x, y, w, h, color),
            AnyFrame::TinySkia(f) => f.fill_rect(x, y, w, h, color),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.fill_rect(x, y, w, h, color),
        }
    }

    pub fn stroke_rounded_rect(&mut self, x: f64, y: f64, w: f64, h: f64,
                                radius: f64, stroke_width: f64, color: Color) {
        let s = self.s();
        let (x, y, w, h, radius, stroke_width) = (x * s, y * s, w * s, h * s, radius * s, stroke_width * s);
        match self {
            AnyFrame::Vello(f)    => f.stroke_rounded_rect(x, y, w, h, radius, stroke_width, color),
            AnyFrame::TinySkia(f) => f.stroke_rounded_rect(x, y, w, h, radius, stroke_width, color),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.stroke_rounded_rect(x, y, w, h, radius, stroke_width, color),
        }
    }

    /// Shaped text with its top-left at `(x, y)`. The layout was shaped at the size the app asked for; on the CPU renderer its glyphs are
    /// rasterized at that size times the scale, at positions scaled the same way.
    pub fn draw_text(&mut self, layout: &glyx_text::TextLayout, x: f64, y: f64, color: Color) {
        match self {
            AnyFrame::Vello(f)    => f.draw_text(layout, x, y, color),
            AnyFrame::TinySkia(f) => { let s = f.ui_scale(); f.draw_text_scaled(layout, x * s, y * s, color, s as f32) }
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.draw_text(layout, x, y, color),
        }
    }

    /// Text under any transform (see `FrameBuilder::draw_text_transformed`). Vello turns the glyphs natively; the
    /// other backends draw the glyph outlines as filled polygons, since their text paths cannot rotate.
    pub fn draw_text_transformed(&mut self, layout: &glyx_text::TextLayout, transform: Affine, color: Color) {
        match self {
            AnyFrame::Vello(f) => f.draw_text_transformed(layout, transform, color),
            _ => {
                // The outlines come out in the coordinates `transform` gives; the drawing methods below scale their input.
                let contours = text_outline::contours(layout, transform);
                if !contours.is_empty() { self.fill_contours(&contours, &Brush::Solid(color), false); }
            }
        }
    }

    /// Clip what is drawn until the matching `pop_layer` to a shape: closed polygons, filled by the even-odd or
    /// non-zero rule. The CPU renderer builds a window-sized mask for it while it is open.
    pub fn push_clip_contours(&mut self, contours: &[Vec<f32>], even_odd: bool) {
        let s = self.s();
        let scaled;
        let contours = if s == 1.0 { contours } else { scaled = scale_contours(contours, s); &scaled[..] };
        match self {
            AnyFrame::Vello(f)    => f.push_clip_contours(contours, even_odd),
            AnyFrame::TinySkia(f) => f.push_clip_contours(contours, even_odd),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.push_clip_contours(contours, even_odd),
        }
    }

    pub fn draw_image(&mut self, image: &ImageData, x: f64, y: f64, w: f64, h: f64) {
        let s = self.s();
        let (x, y, w, h) = (x * s, y * s, w * s, h * s);
        match self {
            AnyFrame::Vello(f)    => f.draw_image(image, x, y, w, h),
            AnyFrame::TinySkia(f) => f.draw_image(image, x, y, w, h),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.draw_image(image, x, y, w, h),
        }
    }

    pub fn draw_image_with_transform(&mut self, image: &ImageData, transform: Affine) {
        let transform = Affine::scale(self.s()) * transform;
        match self {
            AnyFrame::Vello(f)    => f.draw_image_with_transform(image, transform),
            AnyFrame::TinySkia(f) => f.draw_image_with_transform(image, transform),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.draw_image_with_transform(image, transform),
        }
    }

    /// Draw a live camera/video frame. Every frame is a new image shown once,
    /// so the CPU backends convert it without storing it in their image cache
    /// (which would otherwise fill with hundreds of stale frames). Vello
    /// uploads images per scene anyway, so it takes the normal path.
    pub fn draw_frame_image(&mut self, image: &ImageData, transform: Affine) {
        let transform = Affine::scale(self.s()) * transform;
        match self {
            AnyFrame::Vello(f)    => f.draw_image_with_transform(image, transform),
            AnyFrame::TinySkia(f) => f.draw_frame_image(image, transform),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.draw_frame_image(image, transform),
        }
    }

    /// Borrow the inner Vello scene mutably.
    /// Always guard with `supports_caching()` before calling.
    pub fn scene_mut(&mut self) -> &mut Scene {
        match self {
            AnyFrame::Vello(f) => f.scene_mut(),
            _ => panic!("scene_mut called on non-Vello backend"),
        }
    }

    /// Swap out the inner scene — Vello only.
    /// Always guard with `supports_caching()` before calling.
    pub fn replace_scene(&mut self, new: Scene) -> Scene {
        match self {
            AnyFrame::Vello(f) => f.replace_scene(new),
            _ => panic!("replace_scene called on non-Vello backend"),
        }
    }

    /// Append a captured sub-scene — Vello only.
    /// Always guard with `supports_caching()` before calling.
    pub fn append_scene(&mut self, other: &Scene, transform: Option<Affine>) {
        match self {
            AnyFrame::Vello(f) => f.append_scene(other, transform),
            _ => panic!("append_scene called on non-Vello backend"),
        }
    }

    /// Apply `affine` to everything drawn until the matching `pop_transform`.
    /// Vello applies node transforms by compositing a sub-scene instead (see
    /// `append_scene`), so this is a no-op there; callers use one path or the
    /// other based on `supports_caching`.
    pub fn push_transform(&mut self, affine: Affine) {
        // `affine` is in the units of the coordinates drawn under it; the geometry reaches the backend scaled, so its translation must be too.
        let s = self.s();
        let affine = if s == 1.0 { affine } else { Affine::scale(s) * affine * Affine::scale(1.0 / s) };
        match self {
            AnyFrame::Vello(_)    => {}
            AnyFrame::TinySkia(f) => f.push_transform(affine),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.push_transform(affine),
        }
    }

    pub fn pop_transform(&mut self) {
        match self {
            AnyFrame::Vello(_)    => {}
            AnyFrame::TinySkia(f) => f.pop_transform(),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.pop_transform(),
        }
    }

    pub fn push_layer(&mut self, x: f64, y: f64, w: f64, h: f64) {
        let s = self.s();
        let (x, y, w, h) = (x * s, y * s, w * s, h * s);
        match self {
            AnyFrame::Vello(f)    => f.push_layer(x, y, w, h),
            AnyFrame::TinySkia(f) => f.push_layer(x, y, w, h),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.push_layer(x, y, w, h),
        }
    }

    pub fn push_rounded_layer(&mut self, x: f64, y: f64, w: f64, h: f64, radius: f64) {
        let s = self.s();
        let (x, y, w, h, radius) = (x * s, y * s, w * s, h * s, radius * s);
        match self {
            AnyFrame::Vello(f)    => f.push_rounded_layer(x, y, w, h, radius),
            AnyFrame::TinySkia(f) => f.push_rounded_layer(x, y, w, h, radius),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.push_rounded_layer(x, y, w, h, radius),
        }
    }

    pub fn push_layer_with_alpha(&mut self, x: f64, y: f64, w: f64, h: f64, alpha: f32) {
        let s = self.s();
        let (x, y, w, h) = (x * s, y * s, w * s, h * s);
        match self {
            AnyFrame::Vello(f)    => f.push_layer_with_alpha(x, y, w, h, alpha),
            AnyFrame::TinySkia(f) => f.push_layer_with_alpha(x, y, w, h, alpha),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.push_layer_with_alpha(x, y, w, h, alpha),
        }
    }

    pub fn pop_layer(&mut self) {
        match self {
            AnyFrame::Vello(f)    => f.pop_layer(),
            AnyFrame::TinySkia(f) => f.pop_layer(),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.pop_layer(),
        }
    }

    pub fn fill_circle(&mut self, cx: f64, cy: f64, r: f64, color: Color) {
        let s = self.s();
        let (cx, cy, r) = (cx * s, cy * s, r * s);
        match self {
            AnyFrame::Vello(f)    => f.fill_circle(cx, cy, r, color),
            AnyFrame::TinySkia(f) => f.fill_circle(cx, cy, r, color),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.fill_circle(cx, cy, r, color),
        }
    }

    pub fn stroke_circle(&mut self, cx: f64, cy: f64, r: f64, width: f64, color: Color) {
        let s = self.s();
        let (cx, cy, r, width) = (cx * s, cy * s, r * s, width * s);
        match self {
            AnyFrame::Vello(f)    => f.stroke_circle(cx, cy, r, width, color),
            AnyFrame::TinySkia(f) => f.stroke_circle(cx, cy, r, width, color),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.stroke_circle(cx, cy, r, width, color),
        }
    }

    pub fn stroke_line(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64, color: Color) {
        let s = self.s();
        let (x0, y0, x1, y1, width) = (x0 * s, y0 * s, x1 * s, y1 * s, width * s);
        match self {
            AnyFrame::Vello(f)    => f.stroke_line(x0, y0, x1, y1, width, color),
            AnyFrame::TinySkia(f) => f.stroke_line(x0, y0, x1, y1, width, color),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.stroke_line(x0, y0, x1, y1, width, color),
        }
    }

    /// Fill several closed polygons together (shapes with holes), with any brush. Direct2D fills the first stop's
    /// colour for gradients other than linear.
    pub fn fill_contours(&mut self, contours: &[Vec<f32>], brush: &Brush, even_odd: bool) {
        let s = self.s();
        let (scaled_c, scaled_b);
        let contours = if s == 1.0 { contours } else { scaled_c = scale_contours(contours, s); &scaled_c[..] };
        let brush = if s == 1.0 { brush } else { scaled_b = scale_brush(brush, s); &scaled_b };
        match self {
            AnyFrame::Vello(f)    => f.fill_contours(contours, brush, even_odd),
            AnyFrame::TinySkia(f) => f.fill_contours(contours, brush, even_odd),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.fill_contours(contours, brush, even_odd),
        }
    }

    /// Composite the drawing that follows with `kind` (see [`FrameBuilder::set_blend`]). Pass
    /// `BlendKind::SourceOver` to go back, and do so before popping a layer opened after the blend was set.
    /// Direct2D ignores it.
    pub fn set_blend(&mut self, kind: BlendKind) {
        match self {
            AnyFrame::Vello(f)    => f.set_blend(kind),
            AnyFrame::TinySkia(f) => f.set_blend(kind),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(_) => { let _ = kind; }
        }
    }

    /// An image under `transform` at `alpha` opacity (0 to 1).
    pub fn draw_image_alpha(&mut self, image: &ImageData, transform: Affine, alpha: f32) {
        let transform = Affine::scale(self.s()) * transform;
        match self {
            AnyFrame::Vello(f)    => f.draw_image_alpha(image, transform, alpha),
            AnyFrame::TinySkia(f) => f.draw_image_alpha(image, transform, alpha),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.draw_image_alpha(image, transform, alpha),
        }
    }

    /// Fill a polygon from a flat `[x0,y0,…]` point list (auto-closed).
    pub fn fill_path(&mut self, pts: &[f32], color: Color) {
        let s = self.s();
        let scaled;
        let pts = if s == 1.0 { pts } else { scaled = scale_points(pts, s); &scaled[..] };
        match self {
            AnyFrame::Vello(f)    => f.fill_path(pts, color),
            AnyFrame::TinySkia(f) => f.fill_path(pts, color),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.fill_path(pts, color),
        }
    }

    /// `fill_path` with any brush (a linear gradient for chart area fills).
    pub fn fill_path_with_brush(&mut self, pts: &[f32], brush: &Brush) {
        let s = self.s();
        let (scaled_p, scaled_b);
        let pts = if s == 1.0 { pts } else { scaled_p = scale_points(pts, s); &scaled_p[..] };
        let brush = if s == 1.0 { brush } else { scaled_b = scale_brush(brush, s); &scaled_b };
        match self {
            AnyFrame::Vello(f)    => f.fill_path_with_brush(pts, brush),
            AnyFrame::TinySkia(f) => f.fill_path_with_brush(pts, brush),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.fill_path_with_brush(pts, brush),
        }
    }

    /// Stroke a polyline from a flat point list; `closed` joins last→first.
    pub fn stroke_path(&mut self, pts: &[f32], width: f64, closed: bool, color: Color) {
        let s = self.s();
        let width = width * s;
        let scaled;
        let pts = if s == 1.0 { pts } else { scaled = scale_points(pts, s); &scaled[..] };
        match self {
            AnyFrame::Vello(f)    => f.stroke_path(pts, width, closed, color),
            AnyFrame::TinySkia(f) => f.stroke_path(pts, width, closed, color),
            #[cfg(target_os = "windows")]
            AnyFrame::Direct2D(f) => f.stroke_path(pts, width, closed, color),
        }
    }
}

/// A flat `[x0, y0, x1, y1, …]` point list with every coordinate multiplied by `s`.
fn scale_points(pts: &[f32], s: f64) -> Vec<f32> {
    pts.iter().map(|v| (*v as f64 * s) as f32).collect()
}

fn scale_contours(contours: &[Vec<f32>], s: f64) -> Vec<Vec<f32>> {
    contours.iter().map(|c| scale_points(c, s)).collect()
}

/// A brush with its geometry multiplied by `s` (a gradient's end points and radii; a solid colour has none).
fn scale_brush(brush: &Brush, s: f64) -> Brush {
    use vello::peniko::GradientKind;
    let Brush::Gradient(g) = brush else { return brush.clone() };
    let mut g = g.clone();
    let pt = |p: vello::kurbo::Point| vello::kurbo::Point::new(p.x * s, p.y * s);
    match &mut g.kind {
        GradientKind::Linear(p) => { p.start = pt(p.start); p.end = pt(p.end); }
        GradientKind::Radial(p) => {
            p.start_center = pt(p.start_center); p.end_center = pt(p.end_center);
            p.start_radius = (p.start_radius as f64 * s) as f32; p.end_radius = (p.end_radius as f64 * s) as f32;
        }
        GradientKind::Sweep(p) => { p.center = pt(p.center); }
    }
    Brush::Gradient(g)
}

#[cfg(test)]
mod scale_tests {
    use super::*;

    #[test]
    fn points_and_brushes_scale_together() {
        assert_eq!(scale_points(&[1.0, 2.0, 3.5, 4.0], 2.0), vec![2.0, 4.0, 7.0, 8.0]);
        assert_eq!(scale_contours(&[vec![1.0, 1.0], vec![2.0, 3.0]], 1.5), vec![vec![1.5, 1.5], vec![3.0, 4.5]]);
        let g = Brush::Gradient(vello::peniko::Gradient::new_linear((0.0, 10.0), (0.0, 30.0)).with_stops([Color::from_rgba8(255, 0, 0, 255), Color::from_rgba8(0, 0, 255, 255)]));
        let Brush::Gradient(scaled) = scale_brush(&g, 2.0) else { panic!() };
        let vello::peniko::GradientKind::Linear(p) = scaled.kind else { panic!() };
        assert_eq!((p.start.y, p.end.y), (20.0, 60.0));
        // A solid colour is the same colour.
        assert!(matches!(scale_brush(&Brush::Solid(Color::from_rgba8(1, 2, 3, 4)), 3.0), Brush::Solid(_)));
    }
}

// ── AnyRenderer ───────────────────────────────────────────────────────────────

/// Backend-agnostic renderer.
pub enum AnyRenderer {
    Vello(GlyxRenderer),
    TinySkia(TinySkiaRenderer),
    #[cfg(target_os = "windows")]
    Direct2D(Direct2DRenderer),
}

impl AnyRenderer {
    /// Create a renderer from the resolved `BackendKind`.
    pub fn new(gpu: &GpuContext, kind: BackendKind) -> Result<Self, RendererError> {
        match kind {
            BackendKind::Vello { use_cpu } =>
                GlyxRenderer::new(gpu, use_cpu).map(AnyRenderer::Vello),
            BackendKind::TinySkia =>
                TinySkiaRenderer::new(gpu).map(AnyRenderer::TinySkia),
            // Safety fallback only — glyx-core's window-creation code bypasses
            // this constructor for Direct2D entirely (it needs a device
            // context from D2DPresent, which requires the window's HWND;
            // this fn only receives a wgpu GpuContext), mirroring TinySkia's
            // own soft-present bypass of this same constructor. Should never
            // actually be hit; falls back to TinySkia rather than panicking
            // if it somehow is.
            BackendKind::Direct2D =>
                TinySkiaRenderer::new(gpu).map(AnyRenderer::TinySkia),
        }
    }

    /// Set the window background color used to clear the surface each frame.
    pub fn set_background_color(&mut self, color: peniko::Color) {
        match self {
            AnyRenderer::Vello(r)    => r.background_color = color,
            AnyRenderer::TinySkia(r) => r.background_color = color,
            #[cfg(target_os = "windows")]
            AnyRenderer::Direct2D(r) => r.background_color = color,
        }
    }

    /// Sync stored dimensions to the current GPU surface size before `begin_frame`.
    ///
    /// Call this immediately before `begin_frame()` whenever the window may have
    /// been resized since the last frame.  TinySkia creates its per-frame buffer
    /// at the stored size — if stale, dimensions diverge and wgpu panics.
    pub fn notify_resize(&mut self, w: u32, h: u32) {
        match self {
            AnyRenderer::Vello(r)    => r.notify_resize(w, h),
            AnyRenderer::TinySkia(r) => r.notify_resize(w, h),
            #[cfg(target_os = "windows")]
            AnyRenderer::Direct2D(r) => r.notify_resize(w, h),
        }
    }

    pub fn begin_frame(&mut self) -> AnyFrame {
        match self {
            AnyRenderer::Vello(r)    => AnyFrame::Vello(r.begin_frame()),
            AnyRenderer::TinySkia(r) => AnyFrame::TinySkia(r.begin_frame()),
            #[cfg(target_os = "windows")]
            AnyRenderer::Direct2D(r) => AnyFrame::Direct2D(r.begin_frame()),
        }
    }

    /// Not used by the Direct2D backend — it draws directly into its own
    /// device context (no wgpu surface texture involved) and finishes via
    /// `AnyFrame::Direct2D`'s dedicated `finish()`, called directly from
    /// glyx-core's `Present::Direct2D` dispatch arm, mirroring TinySkia's
    /// `finish_frame_soft` bypass of this same method for its soft-present path.
    pub fn render_frame(
        &mut self,
        gpu:     &GpuContext,
        texture: &wgpu::SurfaceTexture,
        frame:   AnyFrame,
    ) -> Result<(), RendererError> {
        match (self, frame) {
            (AnyRenderer::Vello(r),    AnyFrame::Vello(f))    => r.render_frame(gpu, texture, f),
            (AnyRenderer::TinySkia(r), AnyFrame::TinySkia(f)) => r.render_frame(gpu, texture, f),
            _ => unreachable!("AnyRenderer/AnyFrame variant mismatch"),
        }
    }

    pub fn blit_cached_frame(
        &self,
        gpu:     &GpuContext,
        texture: &wgpu::SurfaceTexture,
    ) -> Result<(), RendererError> {
        match self {
            AnyRenderer::Vello(r)    => r.blit_cached_frame(gpu, texture),
            AnyRenderer::TinySkia(r) => r.blit_cached_frame(gpu, texture),
            #[cfg(target_os = "windows")]
            AnyRenderer::Direct2D(_) => Ok(()), // no cached-frame fast path yet
        }
    }

    pub fn trim_resources(&mut self) {
        match self {
            AnyRenderer::Vello(r)    => r.trim_resources(),
            AnyRenderer::TinySkia(r) => r.trim_resources(),
            #[cfg(target_os = "windows")]
            AnyRenderer::Direct2D(r) => r.trim_resources(),
        }
    }

    /// Whether the last frame may be incomplete until its counters are read
    /// (see [`GlyxRenderer::needs_follow_up_frame`]). Only Vello's adaptive
    /// buffers can be caught out.
    pub fn needs_follow_up_frame(&self) -> bool {
        match self {
            AnyRenderer::Vello(r)    => r.needs_follow_up_frame(),
            AnyRenderer::TinySkia(_) => false,
            #[cfg(target_os = "windows")]
            AnyRenderer::Direct2D(_) => false,
        }
    }

    /// Settle a reported follow-up without drawing (see
    /// [`GlyxRenderer::check_follow_up`]); only Vello has one.
    pub fn check_follow_up(&mut self, device: &wgpu::Device) -> FollowUp {
        match self {
            AnyRenderer::Vello(r)    => r.check_follow_up(device),
            AnyRenderer::TinySkia(_) => FollowUp::Settled,
            #[cfg(target_os = "windows")]
            AnyRenderer::Direct2D(_) => FollowUp::Settled,
        }
    }

    pub fn try_save_pipeline_cache(&self) {
        match self {
            AnyRenderer::Vello(r)    => r.try_save_pipeline_cache(),
            AnyRenderer::TinySkia(r) => r.try_save_pipeline_cache(),
            #[cfg(target_os = "windows")]
            AnyRenderer::Direct2D(r) => r.try_save_pipeline_cache(),
        }
    }
}

#[cfg(test)]
mod scene_append_tests {
    use super::*;
    use vello::peniko::{Brush, Color, Fill};

    /// `Encoding::FORCE_NEXT_TRANSFORM` (vello doesn't re-export `Encoding`).
    const FORCE_NEXT_TRANSFORM: u32 = 1;

    fn fill_unit_rect(scene: &mut Scene) {
        let rect = kurbo::Rect::new(0.0, 0.0, 10.0, 10.0);
        scene.fill(Fill::NonZero, Affine::IDENTITY, &Brush::Solid(Color::WHITE), None, &rect);
    }

    #[test]
    fn appending_an_empty_scene_keeps_a_pending_forced_transform() {
        // Regression (vendor/vello patch): after text, the encoding forces the
        // next transform to be re-emitted. Appending an empty cached fragment
        // (a leaf that draws nothing) used to clear that, so the next
        // identity-transform fill was deduplicated and drew with the text's
        // transform, displaced on screen.
        let mut scene = Scene::new();
        fill_unit_rect(&mut scene);
        scene.encoding_mut().flags |= FORCE_NEXT_TRANSFORM; // as after a glyph run
        scene.append(&Scene::new(), None);

        let before = scene.encoding().transforms.len();
        fill_unit_rect(&mut scene);
        assert_eq!(scene.encoding().transforms.len(), before + 1,
                   "the identity transform must be re-encoded after the append");
    }
}
