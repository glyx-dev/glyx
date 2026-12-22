//! glyx-gpu — wgpu device, queue, surface, and adapter management.
//!
//! This crate owns every GPU resource. Nothing else touches `Device`,
//! `Queue`, or `Surface` directly. Other crates receive a `&GpuContext`
//! and call methods on it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use winit::window::Window;

/// Re-exported so callers (e.g. glyx-core's devtools screenshot capture)
/// don't need their own direct `wgpu` dependency just to name `SurfaceTexture`.
pub use wgpu;

#[derive(Debug, Error)]
pub enum GpuError {
    #[error("No suitable GPU adapter found")]
    NoAdapter,
    #[error("Failed to request adapter: {0}")]
    AdapterRequest(#[from] wgpu::RequestAdapterError),
    #[error("Failed to request device: {0}")]
    DeviceRequest(#[from] wgpu::RequestDeviceError),
    #[error("Failed to create surface: {0}")]
    SurfaceCreation(#[from] wgpu::CreateSurfaceError),
}

/// Everything wgpu-related, owned in one place.
pub struct GpuContext {
    pub device:  wgpu::Device,
    pub queue:   wgpu::Queue,
    pub surface: wgpu::Surface<'static>,
    pub config:  wgpu::SurfaceConfiguration,
    pub adapter: wgpu::Adapter,
    /// Kept to create the surface again when it is lost (see [`GpuContext::recreate_surface`]).
    instance:    wgpu::Instance,
    window:      Arc<Window>,
    /// The GPU stopped finishing work, or the device was lost: see [`GpuContext::is_hung`].
    hung:        Arc<AtomicBool>,
}

/// What acquiring the next frame's texture gave.
pub enum Acquired {
    Ready(wgpu::SurfaceTexture),
    /// The window is not visible. Draw when it is again; nothing else needs doing.
    Occluded,
    /// No texture was free in time. The surface is fine: try again shortly.
    Busy,
    /// The surface no longer matches the window: call [`GpuContext::reconfigure`] and try again.
    Outdated,
    /// The surface itself is gone: call [`GpuContext::recreate_surface`] and try again.
    Lost,
    /// wgpu reported a validation error while acquiring. It has been logged; skip this frame.
    Invalid,
}

/// How long a wait for the GPU may take before it is given up on. Far above any real frame; Windows resets a stuck GPU after 2 s.
const GPU_WAIT_LIMIT: Duration = Duration::from_secs(3);

/// Wait for the work submitted so far, for at most `limit`. `false` means it did not finish.
///
/// It waits in short slices on purpose. wgpu's Metal wait returns only once the command buffer's status is `Completed`, and one that
/// failed ends as `Error`, so a single wait without a timeout never returns; its completion is recorded all the same, and the next
/// slice sees it. (The same slices are in the vendored Vello's `read_bump`.)
pub fn wait_for_gpu(device: &wgpu::Device, limit: Duration) -> bool {
    const SLICE: Duration = Duration::from_millis(50);
    let start = Instant::now();
    loop {
        match device.poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(SLICE) }) {
            Ok(_) => return true,
            Err(_) if start.elapsed() >= limit => return false,
            Err(_) => {}
        }
    }
}

impl GpuContext {
    /// Try backend sets in priority order and return the first working
    /// (surface, adapter) pair.
    ///
    /// On Windows we probe DX12 first: the Intel/AMD Vulkan drivers pre-allocate
    /// large memory pools upfront, which on integrated-GPU hardware (where GPU
    /// memory IS system RAM) inflates process RSS by 200–300 MB.  DX12 allocates
    /// on demand and avoids this.  We fall back to all backends if DX12 is
    /// unavailable (old Windows, VMs, CI runners without DX12 support).
    async fn pick_adapter(
        window: Arc<Window>,
    ) -> Result<(wgpu::Instance, wgpu::Surface<'static>, wgpu::Adapter), GpuError> {
        #[cfg(target_os = "windows")]
        let sets: &[wgpu::Backends] = &[wgpu::Backends::DX12, wgpu::Backends::all()];
        #[cfg(not(target_os = "windows"))]
        let sets: &[wgpu::Backends] = &[wgpu::Backends::PRIMARY];

        for &backends in sets {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends,
                // Strip the D3D12/Vulkan validation layer by default — it loads a
                // separate debug DLL and adds ~20 MB of untracked native memory in
                // debug builds.  Set WGPU_VALIDATION=1 to re-enable when hunting
                // GPU bugs (render artifacts, validation errors).
                flags: wgpu::InstanceFlags::from_build_config()
                    .difference(wgpu::InstanceFlags::VALIDATION)
                    .with_env(),
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            // Surface borrows Arc<Window> — 'static is satisfied because Arc
            // keeps the window alive for the lifetime of GpuContext.
            let Ok(surface) = instance.create_surface(Arc::clone(&window)) else {
                continue;
            };
            let adapter = match instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference:       wgpu::PowerPreference::HighPerformance,
                    compatible_surface:     Some(&surface),
                    force_fallback_adapter: false,
                })
                .await
            {
                Ok(a)  => a,
                Err(_) => continue,
            };
            log::info!(
                "GPU adapter: {} ({:?})",
                adapter.get_info().name,
                adapter.get_info().backend,
            );
            return Ok((instance, surface, adapter));
        }

        Err(GpuError::NoAdapter)
    }

    /// Create the GPU context from an existing window.
    ///
    /// `window` must already be visible (call this from `resumed()`).
    pub async fn new(window: Arc<Window>) -> Result<Self, GpuError> {
        let size = window.inner_size();

        let (instance, surface, adapter) = Self::pick_adapter(Arc::clone(&window)).await?;

        // Enable optional features only when the adapter actually supports them.
        // PIPELINE_CACHE is Vulkan-only in wgpu 29; DX12/Metal adapters will
        // not advertise it, so this is a safe no-op on Windows DX12.
        let optional_features = wgpu::Features::PIPELINE_CACHE;
        let enabled_optional  = adapter.features() & optional_features;

        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label:             Some("glyx-device"),
                    required_features: enabled_optional,
                    required_limits:   wgpu::Limits::default(),
                    // MemoryUsage: prefer smaller allocations over pre-allocated
                    // pools. Costs a small amount of GPU throughput but
                    // meaningfully reduces process RSS for UI-heavy workloads.
                    memory_hints:      wgpu::MemoryHints::MemoryUsage,
                    ..Default::default()
                },
            )
            .await?;

        let hung = Arc::new(AtomicBool::new(false));
        device.set_device_lost_callback({
            let hung = Arc::clone(&hung);
            move |reason, message| {
                // `Destroyed` is our own doing (the context was dropped).
                if !matches!(reason, wgpu::DeviceLostReason::Destroyed) {
                    log::error!("GPU device lost: {message}");
                    hung.store(true, Ordering::Relaxed);
                }
            }
        });

        let caps   = surface.get_capabilities(&adapter);
        // Prefer sRGB surface formats; fall back to whatever is available.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);

        // 2 = allows CPU to encode frame N+1 while GPU renders frame N; costs an
        // extra buffered frame of GPU memory. 1 serialises CPU+GPU (real
        // throughput cost) but drops that buffered frame.
        //
        // On integrated/virtual/no adapters, GPU memory IS system RAM (see the
        // DX12-preference comment above), so we trade the throughput for the
        // memory there. Discrete GPUs have their own VRAM budget separate from
        // process RSS, so they keep the full pipeline depth.
        let frame_latency = match tier_from_info(&adapter.get_info()) {
            GpuTier::Integrated | GpuTier::None => 1,
            GpuTier::Discrete | GpuTier::DiscreteIntel => 2,
        };

        // `view_formats` lets a view be created in the paired non-sRGB format
        // (e.g. Bgra8UnormSrgb ↔ Bgra8Unorm) — needed so blit passes that
        // write already-encoded final bytes (Vello's compute output, TinySkia's
        // raw pixmap bytes) can target a raw view of the swapchain texture
        // without the hardware applying an extra, unwanted linear→sRGB encode
        // on store. See `GpuContext::surface_format_raw`.
        let format_raw = format.remove_srgb_suffix();
        let view_formats = if format_raw != format { vec![format_raw] } else { vec![] };

        // COPY_SRC lets devtools read the swapchain texture back for
        // Automation.screenshot (see read_texture_rgba). Most backends
        // support it on the swapchain; added only when the surface actually
        // advertises it, so configure() can't fail over a devtools nicety.
        let copy_src = if caps.usages.contains(wgpu::TextureUsages::COPY_SRC) {
            wgpu::TextureUsages::COPY_SRC
        } else {
            wgpu::TextureUsages::empty()
        };
        let config = wgpu::SurfaceConfiguration {
            usage:                         wgpu::TextureUsages::RENDER_ATTACHMENT | copy_src,
            format,
            width:                         size.width.max(1),
            height:                        size.height.max(1),
            // AutoVsync: picks the best available vsync mode for the platform.
            // On Windows this avoids the DWM Fifo stall that costs ~5–15ms/frame.
            present_mode:                  wgpu::PresentMode::AutoVsync,
            alpha_mode:                    caps.alpha_modes[0],
            view_formats,
            desired_maximum_frame_latency: frame_latency,
        };
        surface.configure(&device, &config);

        Ok(Self { device, queue, surface, config, adapter, instance, window, hung })
    }

    /// Reconfigure the surface after a window resize.
    ///
    /// Safe to call with any size — zero dimensions are clamped to 1 so wgpu
    /// never panics on a minimized window. An unchanged size is a no-op: this
    /// is the resize path, not the recovery path (use [`Self::reconfigure`] or
    /// [`Self::recreate_surface`] when acquisition failed).
    pub fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.config.width && h == self.config.height {
            return; // no-op if size unchanged
        }
        self.config.width  = w;
        self.config.height = h;
        self.reconfigure();
        log::debug!("Surface reconfigured: {}×{}", w, h);
    }

    /// Configure the surface again as it is (it was lost, or no longer matches the window).
    ///
    /// wgpu waits inside `configure` for the GPU to go idle, with no limit, so that wait is done here first, with one; if the GPU does
    /// not finish, the surface is left alone and the context counts as hung.
    pub fn reconfigure(&self) {
        if self.is_hung() || !self.wait_idle() { return; }
        self.surface.configure(&self.device, &self.config);
    }

    /// Create the surface again from the window and configure it, after acquiring a texture reported it lost (wgpu: "The surface
    /// has been lost and needs to be recreated"; configuring the old one again does not bring it back).
    ///
    /// `false` when that failed: the context is then marked hung, so the caller moves the window to the CPU renderer.
    pub fn recreate_surface(&mut self) -> bool {
        if self.is_hung() || !self.wait_idle() { return false; }
        match self.instance.create_surface(Arc::clone(&self.window)) {
            Ok(surface) => {
                self.surface = surface;
                self.surface.configure(&self.device, &self.config);
                log::info!("Surface recreated: {}×{}", self.config.width, self.config.height);
                true
            }
            Err(e) => {
                log::error!("The window's GPU surface was lost and could not be created again: {e}");
                self.hung.store(true, Ordering::Relaxed);
                false
            }
        }
    }

    /// Whether the GPU has stopped finishing work or its device was lost. Nothing more should be drawn with this context, and it should
    /// not be dropped either while work is stuck (wgpu waits for it again there): replace it and `std::mem::forget` it.
    pub fn is_hung(&self) -> bool { self.hung.load(Ordering::Relaxed) }

    /// Record that a wait on this context's device gave up.
    pub fn mark_hung(&self) {
        if !self.hung.swap(true, Ordering::Relaxed) {
            log::error!("The GPU did not finish its work within {} s.", GPU_WAIT_LIMIT.as_secs());
        }
    }

    /// Wait until the GPU has finished what it was given. `false`: it did not in time, and the context is now marked hung.
    pub fn wait_idle(&self) -> bool {
        let done = wait_for_gpu(&self.device, GPU_WAIT_LIMIT);
        if !done { self.mark_hung(); }
        done
    }

    /// Acquire the next frame texture.
    ///
    /// Anything but `Ready` means this frame cannot be shown; see [`Acquired`] for what to do.
    pub fn current_texture(&self) -> Acquired {
        use wgpu::CurrentSurfaceTexture as Current;
        match self.surface.get_current_texture() {
            Current::Success(t) | Current::Suboptimal(t)            => Acquired::Ready(t),
            Current::Occluded                                       => Acquired::Occluded,
            Current::Timeout                                        => Acquired::Busy,
            Current::Outdated                                       => Acquired::Outdated,
            Current::Lost                                           => Acquired::Lost,
            // Configuring again does not fix a validation error; wgpu has already reported it to the error handler.
            Current::Validation                                     => {
                log::warn!("wgpu raised a validation error while acquiring the frame texture; skipping the frame.");
                Acquired::Invalid
            }
        }
    }

    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    /// The non-sRGB pair of `surface_format()` (identical if the surface
    /// format isn't an sRGB variant to begin with). Use this to create a
    /// swapchain texture *view* for blit passes that write pre-encoded final
    /// pixel bytes — writing through an sRGB-format view would apply an
    /// unwanted second gamma encode on top of bytes that are already correct.
    pub fn surface_format_raw(&self) -> wgpu::TextureFormat {
        self.config.format.remove_srgb_suffix()
    }

    /// Whether the swapchain was configured with `COPY_SRC` — i.e. whether
    /// `read_texture_rgba` can actually read it back (see its configure-time
    /// check in `new`). False only on backends that don't advertise it.
    pub fn supports_readback(&self) -> bool {
        self.config.usage.contains(wgpu::TextureUsages::COPY_SRC)
    }

    /// Non-blocking poll — frees staging buffers and command allocators from
    /// completed GPU submissions.  Call once per frame after `present()` to
    /// prevent wgpu's upload ring buffer from growing unboundedly.
    pub fn poll(&self) {
        self.device.poll(wgpu::PollType::Poll).ok();
    }

    /// Copy `texture` back to CPU memory as 0RGB `u32` pixels (same layout
    /// `SoftPresent::last_frame` uses), for devtools screenshots on a
    /// wgpu-presented window. Call with the just-rendered swapchain texture,
    /// before `present()` consumes it.
    ///
    /// Submit a copy of the current surface texture and read it on a worker
    /// thread. Only the copy submission happens on the caller's thread; waiting
    /// for the GPU and mapping the result cannot stall the window event loop.
    pub fn read_texture_rgba_async(
        &self,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> std::sync::mpsc::Receiver<Vec<u32>> {
        let bytes_per_pixel = 4u32;
        let unpadded = width * bytes_per_pixel;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded = unpadded.div_ceil(align) * align;
        let buf_size = (padded as u64) * (height as u64);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glyx-screenshot-readback"),
            size: buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("glyx-screenshot-encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(height) },
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.queue.submit(Some(encoder.finish()));

        let device = self.device.clone();
        let bgr_order = !matches!(self.surface_format_raw(), wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb);
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            const READBACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
            const POLL_SLICE: std::time::Duration = std::time::Duration::from_millis(50);
            let slice = buffer.slice(..);
            let (map_tx, map_rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |r| { let _ = map_tx.send(r); });
            let deadline = std::time::Instant::now() + READBACK_TIMEOUT;
            let mut mapped = false;
            loop {
                match device.poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(POLL_SLICE),
                }) {
                    Ok(_) | Err(wgpu::PollError::Timeout) => {}
                    Err(e) => {
                        log::warn!("screenshot readback poll failed: {e}");
                        break;
                    }
                }
                match map_rx.try_recv() {
                    Ok(Ok(())) => { mapped = true; break; }
                    Ok(Err(e)) => { log::warn!("screenshot readback mapping failed: {e}"); break; }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        log::warn!("screenshot readback mapping callback was dropped");
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
                if std::time::Instant::now() >= deadline {
                    log::warn!("screenshot readback timed out after {READBACK_TIMEOUT:?}");
                    break;
                }
            }
            let pixels = if mapped {
                let data = slice.get_mapped_range();
                let mut out = Vec::with_capacity((width * height) as usize);
                for row in 0..height {
                    let start = (row * padded) as usize;
                    let row_bytes = &data[start..start + unpadded as usize];
                    for px in row_bytes.chunks_exact(4) {
                        let (r, g, b) = if bgr_order { (px[2], px[1], px[0]) } else { (px[0], px[1], px[2]) };
                        out.push(u32::from_be_bytes([0, r, g, b]));
                    }
                }
                drop(data);
                buffer.unmap();
                out
            } else {
                Vec::new()
            };
            let _ = result_tx.send(pixels);
        });
        result_rx
    }

    /// Return live wgpu memory counters: `(buffer_bytes, texture_bytes, allocator_reserved_bytes)`.
    ///
    /// Uses `device.get_internal_counters()` (atomic reads, zero cost) for
    /// live buffer/texture sizes, and `device.generate_allocator_report()`
    /// for the total reserved heap block size.  The difference between
    /// `allocator_reserved_bytes` and `buffer_bytes + texture_bytes` reveals
    /// how much wgpu's DX12/Vulkan allocator is over-reserving in heap blocks.
    /// Returns zeros on backends that do not expose counters, and in builds
    /// without the `counters` feature (everything but dev builds).
    /// Returns `(buffer_bytes, texture_bytes, allocator_reserved_bytes, buffer_count, texture_count)`.
    pub fn memory_counters(&self) -> (u64, u64, u64, u32, u32) {
        let c = self.device.get_internal_counters();
        let buf_bytes  = c.hal.buffer_memory.read().max(0)  as u64;
        let tex_bytes  = c.hal.texture_memory.read().max(0) as u64;
        let buf_count  = c.hal.buffers.read().max(0)  as u32;
        let tex_count  = c.hal.textures.read().max(0) as u32;
        let reserved   = self.device
            .generate_allocator_report()
            .map(|r| r.total_reserved_bytes)
            .unwrap_or(0);
        (buf_bytes, tex_bytes, reserved, buf_count, tex_count)
    }

    pub fn width(&self)  -> u32 { self.config.width  }
    pub fn height(&self) -> u32 { self.config.height }

    /// Classify the adapter into a capability tier for `RenderMode::Auto`.
    ///
    /// Uses `wgpu::DeviceType` rather than VRAM (not exposed by wgpu stable API).
    /// This maps directly to the expected memory cost of each renderer:
    ///
    /// - `None`          → TinySkia  (~97 MB RSS, no GPU allocation at all)
    /// - `Integrated`    → TinySkia  (~97 MB RSS, avoids iGPU buffer pool cost)
    /// - `DiscreteIntel` → Vello     (same GPU-compute path as `Discrete`)
    /// - `Discrete`      → Vello     (~285–328 MB RSS, full GPU compute)
    pub fn gpu_tier(&self) -> GpuTier {
        tier_from_info(&self.adapter.get_info())
    }

    /// Returns the adapter name for logging. Avoids exposing wgpu types outside this crate.
    pub fn adapter_name(&self) -> String {
        format!(
            "{} ({:?})",
            self.adapter.get_info().name,
            self.adapter.get_info().device_type,
        )
    }
}

/// Classify an adapter into a capability tier (shared by `gpu_tier` and `probe_adapter_info`).
fn tier_from_info(info: &wgpu::AdapterInfo) -> GpuTier {
    match info.device_type {
        wgpu::DeviceType::Cpu                                     => GpuTier::None,
        wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other    => GpuTier::Integrated,
        wgpu::DeviceType::IntegratedGpu                           => GpuTier::Integrated,
        wgpu::DeviceType::DiscreteGpu => {
            // Intel PCI vendor ID 0x8086 — covers Arc (Alchemist/Battlemage).
            // Lighter VRAM budget than NVIDIA/AMD flagships, so it is a tier of its own.
            if info.vendor == 0x8086 {
                GpuTier::DiscreteIntel
            } else {
                GpuTier::Discrete
            }
        }
    }
}

/// Query the adapter tier + name WITHOUT creating a device, surface, or
/// swapchain.  Used by `RenderMode::Auto` to decide the backend before any
/// GPU memory is committed: when the answer is TinySkia, the caller can skip
/// wgpu entirely and present via a software surface.
///
/// The instance and adapter created here are dropped on return — an adapter
/// handle alone allocates no device memory pools.
pub async fn probe_adapter_info() -> Option<(GpuTier, String)> {
    #[cfg(target_os = "windows")]
    let sets: &[wgpu::Backends] = &[wgpu::Backends::DX12, wgpu::Backends::all()];
    #[cfg(not(target_os = "windows"))]
    let sets: &[wgpu::Backends] = &[wgpu::Backends::PRIMARY];

    for &backends in sets {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::from_build_config()
                .difference(wgpu::InstanceFlags::VALIDATION)
                .with_env(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        if let Ok(adapter) = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference:       wgpu::PowerPreference::HighPerformance,
                compatible_surface:     None,
                force_fallback_adapter: false,
            })
            .await
        {
            let info = adapter.get_info();
            let name = format!("{} ({:?})", info.name, info.device_type);
            return Some((tier_from_info(&info), name));
        }
    }
    None
}

/// GPU capability tier for renderer auto-selection.
///
/// Derived from `wgpu::AdapterInfo` at startup by [`GpuContext::gpu_tier`].
/// The tier drives `RenderMode::Auto` without glyx-core needing a direct
/// `wgpu` dependency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuTier {
    /// CPU-side software rasterizer (WARP on Windows, llvmpipe on Linux) or no display.
    /// TinySkia is the only viable renderer.
    None,
    /// Integrated or virtual GPU. GPU buffer pools consume real system RAM — avoid them.
    /// TinySkia uses zero GPU memory.
    Integrated,
    /// Intel Arc discrete GPU. Capable but lighter VRAM budget than NVIDIA/AMD.
    /// Runs the Vello GPU-compute path, like `Discrete`.
    DiscreteIntel,
    /// NVIDIA or AMD discrete GPU. Full Vello GPU-compute path justified.
    Discrete,
}
