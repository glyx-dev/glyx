use super::*;
use smallvec::SmallVec;
use crate::render_props::parse_scrollbar_color;

pub(crate) struct RenderCtx<'a> {
    pub nodes: &'a std::collections::HashMap<u32, JsNode>,
    /// Current interpolated values for nodes with an active `@glyx-dev/motion`
    /// transition — each present field is read instead of the node's own
    /// prop. See `crate::motion`.
    pub overrides: &'a std::collections::HashMap<u32, crate::motion::Overrides>,
    pub images: &'a std::collections::HashMap<u32, peniko::ImageData>,
    /// `layout_id → rect` index (see `PerWindowState::resolved_by_id`).
    pub resolved_by_id: &'a std::collections::HashMap<NodeId, ResolvedLayout>,
    /// `z_index`-sorted children per js node id, rebuilt only on change by
    /// `scene::reconcile_z_order` — render never sorts (see `sorted_children`).
    pub z_order: &'a std::collections::HashMap<u32, SmallVec<[u32; 4]>>,
    pub frame: &'a mut AnyFrame,
    pub text_sys: &'a mut TextSystem,
    pub label_cache: &'a mut crate::label_cache::LabelCache,
    pub canvas_cmds: &'a std::collections::HashMap<u32, Vec<CanvasCmd>>,
    /// Interpolated command lists for canvases easing toward new data: drawn
    /// in place of `canvas_cmds` (their target) while they move.
    pub canvas_anim: &'a std::collections::HashMap<u32, Vec<CanvasCmd>>,
    /// Bitmaps of canvases that were repainted unchanged (see `canvas_cache.rs`).
    pub canvas_pixels: &'a mut crate::canvas_cache::CanvasPixelCache,
    /// What each scroller passed on to its children as of the frames drawn so far: `(x, y, frame serial)`. Written as nodes are drawn.
    pub scroll_drawn: &'a mut std::collections::HashMap<u32, (f64, f64, u64)>,
    /// Which frame is being drawn (`PerWindowState::frame_serial` after this frame's increment).
    pub frame_serial: u64,
    /// Accumulated (canvas3d_id, x, y, w, h) for post-Vello 3D overlay rendering.
    #[cfg(feature = "canvas3d")]
    pub canvas3d_overlays: &'a mut Vec<(u32, f32, f32, f32, f32)>,
    /// Accumulated (webview_id, x, y, w, h) for post-render native child-window
    /// positioning — a webview is a real OS child window, not Vello content.
    #[cfg(feature = "webview")]
    pub webview_overlays: &'a mut Vec<(u32, f32, f32, f32, f32)>,
    /// The visible rects `[x, y, w, h]` of the clipping nodes being drawn, innermost last (each already cut
    /// down to its parent's). A scrollbar is drawn inside the innermost one, so a scroller wider than its
    /// clipping ancestor (a table's rows inside a horizontal pane) still shows its bar at the edge you can see.
    pub clips: Vec<[f64; 4]>,
    /// Window dimensions in layout units (physical pixels unless `window.units` is logical) — used for viewport culling.
    pub win_w: f64,
    pub win_h: f64,
    /// Physical pixels per layout unit. The overlays that are placed by the OS or the GPU (a WebView, a `Canvas3D`) are in physical pixels.
    pub ui_scale: f32,
    /// Live camera streams — read-only; latest_image drawn directly via Vello.
    pub camera_streams: &'a std::collections::HashMap<u32, CameraStream>,
    /// Video playback streams — read-only; latest_image drawn directly via Vello.
    pub video_streams: &'a std::collections::HashMap<u32, VideoStream>,
    pub cursor_blink_on: bool,
    pub any_cursor_active: &'a mut bool,
    /// Screen rect (scroll-applied) of the focused TextInput drawing the caret.
    /// Written every frame the caret is active; read by the NEXT frame's damage
    /// computation so blink-only frames repaint just this rect.
    pub cursor_node_rect: &'a mut Option<(f64, f64, f64, f64)>,
    /// Set of node IDs that must be redrawn this frame (dirty_nodes + ancestors + descendants).
    /// An **empty** set means "render everything" (first frame / full invalidation).
    /// A **non-empty** set activates clean-subtree skipping via the scene cache.
    pub dirty_subtrees: &'a std::collections::HashSet<u32>,
    /// Previous frame's per-node Vello scene fragments (read path).
    /// Entries are `remove()`d as they are replayed; leftovers are dropped on swap.
    pub scene_cache: &'a mut std::collections::HashMap<u32, Scene>,
    /// Current frame's captured scene fragments (write path).
    /// Populated during render; swapped into `scene_cache` after present.
    pub scene_cache_new: &'a mut std::collections::HashMap<u32, Scene>,
    /// Cached scene fragments for `RepaintBoundary` subtrees (read path).
    /// Replayed verbatim when none of the boundary's descendants are dirty.
    pub boundary_cache: &'a mut std::collections::HashMap<u32, Scene>,
    /// Write path for `boundary_cache` — swapped after present.
    pub boundary_cache_new: &'a mut std::collections::HashMap<u32, Scene>,
}

impl<'a> RenderCtx<'a> {
    /// Z-sorted children for a node. Reads the precomputed `z_order` table
    /// (rebuilt only on change by `scene::reconcile_z_order`); falls back to a
    /// live sort for any node that renders before its first reconcile, keeping
    /// the old semantics (stable by document order for z_index ties).
    fn sorted_children(&self, id: u32) -> SmallVec<[u32; 4]> {
        match self.z_order.get(&id) {
            Some(list) => list.clone(),
            None => {
                let mut list: SmallVec<[u32; 4]> = self.nodes.get(&id)
                    .map(|n| n.children.iter().copied().collect())
                    .unwrap_or_default();
                list.sort_by_key(|&cid| self.nodes.get(&cid).and_then(|n| n.props.z_index).unwrap_or(0));
                list
            }
        }
    }
}

fn apply_opacity(c: peniko::Color, opacity: f32) -> peniko::Color {
    if opacity >= 1.0 { c } else { c.multiply_alpha(opacity) }
}

/// Draw a border on one node. Uniform widths + colours + radii keep the old
/// single centred stroke; per-corner radii use the same centred stroke on a
/// flattened contour; per-side widths/colours draw four inside bands with a
/// diagonal join at each corner.
fn draw_border(
    frame: &mut AnyFrame,
    x: f64, y: f64, w: f64, h: f64,
    widths: [f64; 4],
    colors: [[u8; 4]; 4],
    radii: [f64; 4],
    contour: Option<&[f32]>,
    opacity: f32,
) {
    if !widths.iter().any(|v| *v > 0.0) {
        return;
    }
    let uniform_widths = crate::border::widths_are_uniform(widths);
    let uniform_radii = crate::border::radii_are_uniform(radii);
    let uniform_colors = colors.iter().all(|c| *c == colors[0]);
    let color = |c: [u8; 4]| apply_opacity(rgba_to_vello(c), opacity);

    if uniform_widths && uniform_colors && uniform_radii {
        frame.stroke_rounded_rect(x, y, w, h, radii[0], widths[0], color(colors[0]));
        return;
    }
    if uniform_widths && uniform_colors {
        // Same centred stroke as the uniform border, but with four corner
        // radii: stroke the flattened outline.
        let owned;
        let pts = match contour {
            Some(c) => c,
            None => {
                owned = crate::border::rounded_rect_contour(x, y, w, h, radii);
                &owned
            }
        };
        if pts.len() >= 6 {
            frame.stroke_path(pts, widths[0], true, color(colors[0]));
        }
        return;
    }
    for side in crate::border::BorderSide::ALL {
        let idx = side.index();
        if widths[idx] <= 0.0 {
            continue;
        }
        let pts = crate::border::side_contour(side, x, y, w, h, widths, radii);
        if pts.len() >= 6 {
            frame.fill_path(&pts, color(colors[idx]));
        }
    }
}


/// The scroll offsets a clipping node passes on to its children: what it inherits from the scrollers around it, plus its own offset clamped to
/// what its content allows, in whole pixels (so scrolling is a shift of whole pixels, which `scroll_blit` can do by moving the last frame's
/// rows). Shared by the renderer and by the blit's detection, so both mean the same thing by "how far this has scrolled".
///
/// `rect` is the node's layout rectangle `(x, y, w, h)`; `max_child_bottom` / `max_child_right` are the furthest child edges (infinite when not
/// a clip node or no children); `pad` the node's padding. `scale` is the physical pixels per layout unit: the offsets are rounded to whole
/// *physical* pixels (1 in physical mode, where that is whole layout units).
#[allow(clippy::too_many_arguments)]
pub(crate) fn child_scroll_of(
    scroll_x: f64, scroll_y: f64, own_x: Option<f32>, own_y: Option<f32>, is_clip: bool,
    max_child_bottom: f64, max_child_right: f64, pad: f64, rect: (f64, f64, f64, f64), scale: f64,
) -> (f64, f64) {
    let (rx, ry, rw, rh) = rect;
    let x = match own_x {
        None => scroll_x,
        Some(ox) if is_clip && max_child_right.is_finite() => {
            let max_s = (max_child_right + pad - (rx + rw)).max(0.0);
            scroll_x + (ox as f64).min(max_s).max(0.0)
        }
        Some(ox) if is_clip => scroll_x + (ox as f64).max(0.0),
        Some(ox) => scroll_x + ox as f64,
    };
    // Inherited scroll (from outer ScrollViews) must always pass through; clamp only THIS node's own scroll offset against its own overflow.
    // Otherwise a small clip:true box inside a scrolled ancestor would reset its children to the un-scrolled position (text drifts out of
    // the box and appears to vanish).
    let own = own_y.unwrap_or(0.0) as f64;
    let y = if is_clip && max_child_bottom.is_finite() {
        let max_s = (max_child_bottom + pad - (ry + rh)).max(0.0);
        scroll_y + own.min(max_s).max(0.0)
    } else if is_clip {
        scroll_y + own.max(0.0)
    } else {
        scroll_y + own
    };
    ((x * scale).round() / scale, (y * scale).round() / scale)
}

pub(crate) fn render_subtree(id: u32, scroll_x: f64, scroll_y: f64, opacity: f32, ctx: &mut RenderCtx<'_>) {
    // ── O4b: clean-node fast path ────────────────────────────────────────
    // If dirty_subtrees is non-empty AND this node is absent from it, the node
    // didn't change this frame.  Replay its cached Vello scene fragment — no
    // tree traversal, no draw-call construction.
    //
    // Canvas3D nodes are deliberately excluded from the cache: they push entries
    // onto `canvas3d_overlays` as a side-effect, and their Vello scene fragment
    // is empty (3D rendering happens in a separate post-Vello GPU pass).
    if !ctx.dirty_subtrees.is_empty() && !ctx.dirty_subtrees.contains(&id) {
        // Only LEAF nodes (no children) use the scene fragment cache.
        // Caching at the container level causes O(depth) memory growth: each
        // ancestor stores all its descendants' draw calls redundantly.  With
        // leaf-only caching, memory is O(leaf_count × avg_leaf_scene_size).
        //
        // Camera and Video nodes are never cached: their image data changes
        // asynchronously (outside JS props / UpdateNode), so a cached scene
        // would show a stale frame on frames when another node is dirty.
        // Canvas3D is never cached: its Vello fragment is empty; 3D rendering
        // happens in a separate post-Vello GPU pass.
        if let Some(node_peek) = ctx.nodes.get(&id) {
            let is_leaf      = node_peek.children.is_empty();
            let never_cache  = matches!(node_peek.node_type,
                NodeType::Canvas3D | NodeType::Camera | NodeType::Video | NodeType::WebView);
            if is_leaf && !never_cache && ctx.frame.supports_caching() {
                if let Some(cached) = ctx.scene_cache.remove(&id) {
                    if opacity >= 1.0 {
                        // Inherited opacity is full — cached colors are correct.
                        ctx.frame.append_scene(&cached, None);
                        ctx.scene_cache_new.insert(id, cached);
                        return;
                    }
                    // Inherited opacity < 1.0 — cached fragment has stale baked-in
                    // colors (captured under a different parent opacity).  Discard it
                    // and fall through to a fresh render.  is_cacheable below will be
                    // false (opacity < 1.0), so the fresh render won't re-cache with
                    // the wrong opacity either.
                }
                // Cache miss or stale-opacity discard: fall through to full render so
                // the cache entry is populated for the next frame (if opacity == 1).
            }
            // Containers: fall through to traverse children and draw own bg/border.
            // Camera/Video/Canvas3D: fall through to always render fresh.
        }
    }

    let Some(node)      = ctx.nodes.get(&id)                                        else { return };
    // Hidden nodes and their entire subtree are invisible — skip rendering.
    if node.props.hidden.unwrap_or(false) { return; }
    let Some(layout_id) = node.layout_id                                             else { return };
    let Some(rl)        = ctx.resolved_by_id.get(&layout_id).copied()                    else { return };

    let rx = rl.x as f64 - scroll_x;
    let ry = rl.y as f64 - scroll_y;
    let rw = rl.width  as f64;
    let rh = rl.height as f64;

    // Animated values win over the node's props while a transition runs.
    let ov = ctx.overrides.get(&id);
    let own_opacity = ov.and_then(|o| o.opacity)
        .unwrap_or_else(|| node.props.opacity.unwrap_or(1.0));
    let eff_radius    = ov.and_then(|o| o.radius).or(node.props.border_radius).unwrap_or(0.0) as f64;
    let eff_radii = if let Some(r) = ov.and_then(|o| o.radius) {
        let r = if r.is_finite() { r.max(0.0) as f64 } else { 0.0 };
        [r; 4]
    } else {
        node.props.effective_border_radii().map(|r| r as f64)
    };
    let eff_widths = node.props.effective_border_widths().map(|w| w as f64);
    let eff_colors = if let Some(c) = ov.and_then(|o| o.border_color) {
        [c; 4]
    } else {
        node.props.effective_border_colors()
    };
    let eff_bg        = ov.and_then(|o| o.background).or(node.props.background_color);
    let eff_shadow    = ov.and_then(|o| o.shadow).or(node.box_shadow);
    let eff_transform = ov.and_then(|o| o.transform).or(node.transform);
    let child_opacity = opacity * own_opacity;

    // ── Viewport culling ──────────────────────────────────────────────────────
    // Skip nodes entirely outside the window — analogous to Chromium's tile
    // rasterization: only content inside the visible area generates GPU draw calls.
    //
    // `rx` / `ry` already incorporate all accumulated scroll_x / scroll_y from outer ScrollViews,
    // so this correctly culls items scrolled out of view on either axis.
    //
    // Nodes with a CSS transform are exempt: translate/rotate can move an
    // off-screen layout box back into the visible area.
    //
    // Leaf nodes: preserve their scene-cache entry so a scroll-in is free
    // (replays the cached fragment rather than re-rendering).
    // Container nodes: the whole subtree is skipped — children are bounded by
    // their parent in normal flow (Glyx has no absolute positioning), so all
    // descendants are also off-screen.  Their cache entries are dropped and
    // repopulated lazily on scroll-in (the "tile rasterize on demand" path).
    let has_transform = eff_transform.is_some();
    let off_screen = !has_transform
        && (ry + rh <= 0.0 || ry >= ctx.win_h || rx + rw <= 0.0 || rx >= ctx.win_w);

    if off_screen {
        if node.children.is_empty() {
            // Leaf: keep cache entry alive across frames.
            if let Some(cached) = ctx.scene_cache.remove(&id) {
                ctx.scene_cache_new.insert(id, cached);
            }
        }
        // Container: drop subtree — children repopulate cache on scroll-in.
        return;
    }

    // ── O4b: scene capture (leaf nodes only) ─────────────────────────────
    // Capture a Scene fragment only for LEAF nodes (no children).
    // Caching container scenes is redundant: every ancestor's fragment already
    // contains its descendants' draw calls, inflating memory O(depth)-fold.
    // Camera, Video, and Canvas3D are never cached (see early-return comment).
    // Only cache when the inherited opacity is exactly 1.0.  If the parent chain
    // contributes any opacity, colors are baked with that value; caching them would
    // replay stale colors if the parent's opacity later changes (e.g. a button
    // toggling between opacity=0 and opacity=1).
    let is_cacheable = ctx.frame.supports_caching()
        && node.children.is_empty()
        && !matches!(node.node_type,
            NodeType::Canvas3D | NodeType::Camera | NodeType::Video | NodeType::WebView)
        && opacity >= 1.0;
    let capture_parent: Option<Scene> = if is_cacheable {
        Some(ctx.frame.replace_scene(Scene::new()))
    } else {
        None
    };

    // ── Transform handling ───────────────────────────────────────────────
    // If the node has a transform, render node + children into a temporary
    // scene, then append it to the main scene with the computed Affine.
    // (The Affine itself is pre-parsed on the node — see `render_props`.)
    let node_transform = eff_transform;
    let mut _transform_sub: Option<(Scene, peniko::kurbo::Affine)> = None;
    // Non-Vello backends (TinySkia, Direct2D) apply it as a frame transform
    // instead, popped at the end of this node.
    let mut transform_pushed = false;
    if let Some(affine) = node_transform {
        // Center the transform on the element's bounding box
        // (equivalent to CSS transform-origin: center center)
        let cx = rx + rw / 2.0;
        let cy = ry + rh / 2.0;
        let centered = peniko::kurbo::Affine::translate((cx, cy))
            * affine
            * peniko::kurbo::Affine::translate((-cx, -cy));
        if ctx.frame.supports_caching() {
            let parent = ctx.frame.replace_scene(Scene::new());
            _transform_sub = Some((parent, centered));
        } else {
            ctx.frame.push_transform(centered);
            transform_pushed = true;
        }
    }

    match node.node_type {
        NodeType::View => {
            let radii = eff_radii;
            let radii_uniform = crate::border::radii_are_uniform(radii);
            let contour = if radii_uniform {
                None
            } else {
                Some(crate::border::rounded_rect_contour(rx, ry, rw, rh, radii))
            };

            // ── Box shadow ────────────────────────────────────────────────
            if let Some((sx, sy, sc)) = eff_shadow {
                let sc = apply_opacity(sc, child_opacity);
                if radii_uniform {
                    ctx.frame.fill_rounded_rect(rx + sx, ry + sy, rw, rh, radii[0], sc);
                } else {
                    let c = crate::border::rounded_rect_contour(rx + sx, ry + sy, rw, rh, radii);
                    ctx.frame.fill_path(&c, sc);
                }
            }

            // ── Background (gradient takes precedence over solid) ─────────
            if let Some((c1, c2)) = node.gradient {
                let gradient = peniko::Gradient::new_linear(
                    glyx_renderer::peniko::kurbo::Point::new(rx, ry),
                    glyx_renderer::peniko::kurbo::Point::new(rx, ry + rh),
                )
                .with_stops([
                    (0.0_f32, apply_opacity(c1, child_opacity)),
                    (1.0_f32, apply_opacity(c2, child_opacity)),
                ]);
                let brush = peniko::Brush::Gradient(gradient);
                if radii_uniform {
                    ctx.frame.fill_rounded_rect_with_brush(rx, ry, rw, rh, radii[0], &brush);
                } else {
                    let c = contour.as_ref().expect("per-corner radii have a contour");
                    ctx.frame.fill_path_with_brush(c, &brush);
                }
            } else if let Some(bg) = eff_bg.map(|c| apply_opacity(rgba_to_vello(c), child_opacity)) {
                if radii_uniform {
                    ctx.frame.fill_rounded_rect(rx, ry, rw, rh, radii[0], bg);
                } else {
                    let c = contour.as_ref().expect("per-corner radii have a contour");
                    ctx.frame.fill_path(c, bg);
                }
            }

            // ── Border ────────────────────────────────────────────────────
            draw_border(ctx.frame, rx, ry, rw, rh, eff_widths, eff_colors, radii, contour.as_deref(), child_opacity);

            let overflows = matches!(node.props.overflow.as_deref(), Some("hidden" | "scroll"));
            let is_clip = node.props.clip.unwrap_or(false) || overflows;

            // Compute max child bottom once — needed for both scroll clamping and scrollbar drawing.
            let max_child_bottom: f64 = if is_clip {
                node.children.iter()
                    .filter_map(|&cid| {
                        let cn   = ctx.nodes.get(&cid)?;
                        let clid = cn.layout_id?;
                        ctx.resolved_by_id.get(&clid).copied()
                            .map(|crl| (crl.y + crl.height) as f64)
                    })
                    .fold(f64::NEG_INFINITY, f64::max)
            } else {
                f64::NEG_INFINITY
            };

            // Horizontal scrolling is opt-in: only a node that carries `scroll_offset_x` (even 0) scrolls
            // sideways, so an ordinary clip box whose content happens to be wider is not affected.
            let own_x = node.props.scroll_offset_x;
            let max_child_right: f64 = if is_clip && own_x.is_some() {
                node.children.iter()
                    .filter_map(|&cid| {
                        let cn   = ctx.nodes.get(&cid)?;
                        let clid = cn.layout_id?;
                        ctx.resolved_by_id.get(&clid).copied()
                            .map(|crl| (crl.x + crl.width) as f64)
                    })
                    .fold(f64::NEG_INFINITY, f64::max)
            } else {
                f64::NEG_INFINITY
            };
            let pad = match node.props.padding { Some(LengthValue::Px(px)) => px as f64, _ => 0.0 };
            let (child_scroll_x, child_scroll_y) = child_scroll_of(
                scroll_x, scroll_y, own_x, node.props.scroll_offset_y, is_clip, max_child_bottom, max_child_right, pad,
                (rl.x as f64, rl.y as f64, rw, rh), ctx.ui_scale as f64,
            );
            // What a scroller showed this frame, so the next frame can tell a pure scroll from anything else (see `scroll_blit`).
            if own_x.is_some() || node.props.scroll_offset_y.is_some() {
                ctx.scroll_drawn.insert(id, (child_scroll_x, child_scroll_y, ctx.frame_serial));
            }

            // The clipping ancestor's visible rect, before this node's own joins the stack.
            let outer_clip = ctx.clips.last().copied();
            if is_clip {
                if radii_uniform {
                    if radii[0] > 0.0 {
                        ctx.frame.push_rounded_layer(rx, ry, rw, rh, radii[0]);
                    } else {
                        ctx.frame.push_layer(rx, ry, rw, rh);
                    }
                } else if let Some(c) = &contour {
                    let contours = [c.to_vec()];
                    ctx.frame.push_clip_contours(&contours, false);
                }
                let (x0, y0) = outer_clip.map_or((rx, ry), |c| (rx.max(c[0]), ry.max(c[1])));
                let (x1, y1) = outer_clip.map_or((rx + rw, ry + rh), |c| ((rx + rw).min(c[0] + c[2]), (ry + rh).min(c[1] + c[3])));
                ctx.clips.push([x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]);
            }

            // Children in z_order (pre-sorted on change — see `reconcile_z_order`).
            let children = ctx.sorted_children(id);
            for child_id in children {
                render_subtree(child_id, child_scroll_x, child_scroll_y, child_opacity, ctx);
            }

            // ── Scrollbar (drawn on top of children, inside clip) ────────
            if is_clip && node.props.show_scrollbar.unwrap_or(true) && max_child_bottom.is_finite() {
                let bar_w = node.props.scrollbar_width.unwrap_or(8.0) as f64;
                let bar_color = node.props.scrollbar_color.as_deref()
                    .map(parse_scrollbar_color)
                    .unwrap_or_else(|| peniko::Color::from_rgba8(140, 140, 170, 153));
                // Both rl.y and max_child_bottom are window-absolute. Content height is
                // the distance from this node's top to the furthest child bottom.
                let content_height = max_child_bottom - rl.y as f64;
                // The bar sits on the right edge you can see: a list as wide as its table is cut off by the
                // pane around it, and its own right edge may be far off to the side.
                let visible_w = outer_clip.map_or(rw, |c| ((rx + rw).min(c[0] + c[2]) - rx).max(0.0));
                draw_scrollbar(rx, ry, visible_w, rh, child_scroll_y, content_height, bar_w, bar_color, ctx.frame);
            }
            if is_clip && own_x.is_some() && node.props.show_scrollbar.unwrap_or(true) && max_child_right.is_finite() {
                let bar_w = node.props.scrollbar_width.unwrap_or(8.0) as f64;
                let bar_color = node.props.scrollbar_color.as_deref()
                    .map(parse_scrollbar_color)
                    .unwrap_or_else(|| peniko::Color::from_rgba8(140, 140, 170, 153));
                let content_width = max_child_right - rl.x as f64;
                let visible_h = outer_clip.map_or(rh, |c| ((ry + rh).min(c[1] + c[3]) - ry).max(0.0));
                draw_hscrollbar(rx, ry, rw, visible_h, child_scroll_x, content_width, bar_w, bar_color, ctx.frame);
            }

            if is_clip {
                ctx.clips.pop();
                ctx.frame.pop_layer();
            }
        }

        NodeType::Image => {
            let radii = eff_radii;
            let radii_uniform = crate::border::radii_are_uniform(radii);
            let contour = if radii_uniform {
                None
            } else {
                Some(crate::border::rounded_rect_contour(rx, ry, rw, rh, radii))
            };
            let resize_mode = node.props.image_resize_mode.as_deref().unwrap_or("stretch");
            if let Some(image_id) = node.props.image_id {
                if let Some(image) = ctx.images.get(&image_id) {
                    let iw = image.width as f64;
                    let ih = image.height as f64;
                    let (dx, dy, dw, dh) = match resize_mode {
                        "contain" => {
                            let s = (rw / iw).min(rh / ih);
                            let dw = iw * s;
                            let dh = ih * s;
                            let dx = rx + (rw - dw) * 0.5;
                            let dy = ry + (rh - dh) * 0.5;
                            (dx, dy, dw, dh)
                        }
                        "cover" => {
                            let s = (rw / iw).max(rh / ih);
                            let dw = iw * s;
                            let dh = ih * s;
                            let dx = rx + (rw - dw) * 0.5;
                            let dy = ry + (rh - dh) * 0.5;
                            (dx, dy, dw, dh)
                        }
                        _ => (rx, ry, rw, rh),
                    };

                    let needs_clip = resize_mode == "cover" || radii.iter().any(|r| *r > 0.0);
                    if needs_clip {
                        if radii.iter().all(|r| *r <= 0.0) {
                            ctx.frame.push_layer(rx, ry, rw, rh);
                        } else if radii_uniform {
                            ctx.frame.push_rounded_layer(rx, ry, rw, rh, radii[0]);
                        } else if let Some(c) = &contour {
                            let contours = [c.to_vec()];
                            ctx.frame.push_clip_contours(&contours, false);
                        }
                    }

                    ctx.frame.draw_image(image, dx, dy, dw, dh);

                    if needs_clip {
                        ctx.frame.pop_layer();
                    }

                    draw_border(ctx.frame, rx, ry, rw, rh, eff_widths, eff_colors, radii, contour.as_deref(), child_opacity);
                } else {
                    if radii_uniform {
                        ctx.frame.fill_rounded_rect(rx, ry, rw, rh, radii[0], apply_opacity(colors::TEXT_MUTED, child_opacity));
                    } else if let Some(c) = &contour {
                        ctx.frame.fill_path(c, apply_opacity(colors::TEXT_MUTED, child_opacity));
                    }
                }
            } else {
                if radii_uniform {
                    ctx.frame.fill_rounded_rect(rx, ry, rw, rh, radii[0], apply_opacity(colors::TEXT_MUTED, child_opacity));
                } else if let Some(c) = &contour {
                    ctx.frame.fill_path(c, apply_opacity(colors::TEXT_MUTED, child_opacity));
                }
            }
        }

        NodeType::Text => {
            let text       = node.props.text.as_deref().unwrap_or("Text");
            let color      = node.props.color.unwrap_or([255, 255, 255, 255]);
            let underline = node.props.text_decoration_line.as_deref() == Some("underline");
            // Shaping + placement come from the SAME mapping the JS hit-test
            // bindings use (`glyx_runtime::text_props`) — see glyx-text's
            // `TextBox` for the rules themselves (single-line inputs shaped
            // unbounded and panned by textScrollX, +1px wrap guard, alignment
            // shift, vertical centering except for multiline editors). Keeping
            // one copy is what makes a click land on the glyph drawn under it.
            let tstyle = glyx_runtime::text_props::text_style(&node.props);
            let tbox   = glyx_runtime::text_props::text_box(&node.props, rw as f32, rh as f32);
            let font_size   = tstyle.font_size;
            let bold        = tstyle.bold;
            let italic      = tstyle.italic;
            let line_height = tstyle.line_height;
            let family      = tstyle.family;
            let max_width   = tbox.wrap_width();
            let show_cursor     = node.props.show_cursor.unwrap_or(false);
            // numberOfLines={1} on display text: cut to the box with "…".
            // (Editors and single-line inputs scroll instead.)
            let ellipsized = if node.props.number_of_lines == Some(1) && !show_cursor && !tbox.single_line {
                ctx.text_sys.ellipsize_in(text, font_size, bold, italic, rw as f32, family)
            } else { None };
            let text = ellipsized.as_deref().unwrap_or(text);
            let cursor_position = node.props.cursor_position.map(|p| p as usize);
            let selection_start = node.props.selection_start.map(|p| p as usize);
            let selection_end   = node.props.selection_end.map(|p| p as usize);
            let ime_preedit_start = node.props.ime_preedit_start.map(|p| p as usize);
            let ime_preedit_end   = node.props.ime_preedit_end.map(|p| p as usize);

            // LabelKey::new() is allocation-free (hashes text, packs fields).
            // Derive it twice instead of cloning — cheaper than a String clone.
            if ctx.label_cache.peek(&LabelKey::new(text, font_size, max_width, bold, italic, line_height).in_family(family)).is_none() {
                let lbl = CachedLabel::new_in(ctx.text_sys, text, font_size, max_width, color, bold, italic, line_height, family);
                ctx.label_cache.put(LabelKey::new(text, font_size, max_width, bold, italic, line_height).in_family(family), lbl);
            }
            let label = ctx.label_cache.get(&LabelKey::new(text, font_size, max_width, bold, italic, line_height).in_family(family)).unwrap();

            let (dx, dy) = tbox.origin(label.width as f32, label.text_height as f32);
            let tx = rx + dx as f64;
            let ty = ry + dy as f64;

            let label_width = label.width;
            // Cursor/selection positioned using font metrics (not the line-box)
            // so they align with visible glyph strokes rather than floating above
            // them due to Parley's line leading.
            let cur_top    = ty + label.cursor_top;
            let cur_height = label.cursor_height;

            // 1. Selection highlight — drawn before text so text renders on top.
            // Per-visual-line rects (soft wraps + '\n' included): the selection
            // range is intersected with each line's byte range, and x extents
            // measured against that line's own text (same trick as the caret).
            if let (Some(ss), Some(se)) = (selection_start, selection_end) {
                if ss < se {
                    let sel_color = apply_opacity(
                        peniko::Color::from_rgba8(100, 120, 255, 120), child_opacity);
                    let sb = text.char_indices().nth(ss).map(|(b, _)| b).unwrap_or(text.len());
                    let eb = text.char_indices().nth(se).map(|(b, _)| b).unwrap_or(text.len());
                    for (ls, le, l_top, l_bot, l_right) in label.layout.line_ranges() {
                        if le <= sb || ls >= eb { continue; }
                        let a = sb.max(ls);
                        let b = eb.min(le);
                        let cp_a = text[ls..a].chars().count();
                        let x0 = ctx.text_sys.measure_to_cursor_styled(
                            &text[ls..], font_size, max_width, cp_a, bold, italic, family) as f64;
                        // Selection reaching THIS line's end (newline or soft
                        // wrap): use the line's right edge — measuring a cursor
                        // at the boundary lands on the next line (x = 0).
                        let to_line_end = b >= le || text[b..le].starts_with('\n');
                        let x1 = if to_line_end {
                            l_right as f64
                        } else {
                            let cp_b = text[ls..b].chars().count();
                            ctx.text_sys.measure_to_cursor_styled(
                                &text[ls..], font_size, max_width, cp_b, bold, italic, family) as f64
                        };
                        // Fully-selected empty lines still get a visible sliver
                        // so line coverage reads clearly.
                        let w = (x1 - x0).max(if to_line_end && eb > le { 4.0 } else { 0.0 });
                        if w > 0.0 {
                            ctx.frame.fill_rounded_rect(
                                tx + x0, ty + l_top as f64, w, (l_bot - l_top) as f64, 0.0,
                                sel_color,
                            );
                        }
                    }
                }
            }

            // 2. Draw shaped text.
            ctx.frame.draw_text(&label.layout, tx, ty, apply_opacity(rgba_to_vello(color), child_opacity));

            // 2a. Underline — drawn as a thin rect 1px below the baseline.
            // Uses cur_top/cur_height (font-metrics-derived, same values the
            // caret uses) rather than label.text_height, which is Parley's
            // full line-box height including leading — for rows mixing
            // regular/bold spans of different metrics, text_height put the
            // underline well below the glyphs it was meant to decorate.
            if underline && label.width > 0.0 {
                let ul_y = cur_top + cur_height + 1.0;
                ctx.frame.fill_rounded_rect(
                    tx, ul_y, label.width, 1.0, 0.0,
                    apply_opacity(rgba_to_vello(color), child_opacity),
                );
            }

            // 2b. IME composition underline — same per-line byte-range → x-extent
            // approach as the selection highlight above, but drawn as a thin
            // underline (matching the platform convention for in-progress IME
            // text) instead of a filled background.
            if let (Some(ps), Some(pe)) = (ime_preedit_start, ime_preedit_end) {
                if ps < pe {
                    let ime_color = apply_opacity(rgba_to_vello(color), child_opacity);
                    let pb = text.char_indices().nth(ps).map(|(b, _)| b).unwrap_or(text.len());
                    let eb = text.char_indices().nth(pe).map(|(b, _)| b).unwrap_or(text.len());
                    for (ls, le, _l_top, l_bot, l_right) in label.layout.line_ranges() {
                        if le <= pb || ls >= eb { continue; }
                        let a = pb.max(ls);
                        let b = eb.min(le);
                        let cp_a = text[ls..a].chars().count();
                        let x0 = ctx.text_sys.measure_to_cursor_styled(
                            &text[ls..], font_size, max_width, cp_a, bold, italic, family) as f64;
                        let to_line_end = b >= le || text[b..le].starts_with('\n');
                        let x1 = if to_line_end {
                            l_right as f64
                        } else {
                            let cp_b = text[ls..b].chars().count();
                            ctx.text_sys.measure_to_cursor_styled(
                                &text[ls..], font_size, max_width, cp_b, bold, italic, family) as f64
                        };
                        let w = x1 - x0;
                        if w > 0.0 {
                            let ul_y = ty + l_bot as f64 - 2.0;
                            ctx.frame.fill_rounded_rect(tx + x0, ul_y, w, 1.0, 0.0, ime_color);
                        }
                    }
                }
            }

            // 3. Blinking cursor line — uses same metrics as selection highlight.
            if show_cursor {
                *ctx.any_cursor_active = true;
                // Whole node rect (not just the caret line): erases the caret's
                // previous x-position too when the damage path repaints it.
                // Height is clamped up to the rendered text height — the layout
                // box can lag the wrapped line count, and a too-short blink
                // damage rect clips the caret on later lines to a "dot".
                *ctx.cursor_node_rect = Some((rx, ry, rw, rh.max(label.text_height)));
                if ctx.cursor_blink_on {
                    let (cx, cy) = if let Some(cp) = cursor_position {
                        let char_count = text.chars().count();
                        let cp = cp.min(char_count);
                        // Find the wrapped line containing the caret so it
                        // blinks on the correct visual line, not always the
                        // first (explicit '\n' AND soft wraps).
                        let byte_idx = text.char_indices().nth(cp)
                            .map(|(b, _)| b).unwrap_or(text.len());
                        let (line_top, line_start) = label.layout.caret_line(byte_idx);
                        let first_top = label.layout.caret_line(0).0;
                        let cp_in_line = text[line_start..byte_idx].chars().count();
                        let cx = ctx.text_sys.measure_to_cursor_styled(
                            &text[line_start..], font_size, max_width, cp_in_line, bold, italic, family,
                        ) as f64;
                        (cx, cur_top + (line_top - first_top) as f64)
                    } else {
                        (label_width, cur_top)
                    };
                    ctx.frame.fill_rounded_rect(
                        tx + cx, cy, 2.0, cur_height, 0.0,
                        apply_opacity(rgba_to_vello(color), child_opacity),
                    );
                }
            }
        }

        NodeType::Canvas => {
            // Draw optional background.
            if let Some(bg) = eff_bg.map(|c| apply_opacity(rgba_to_vello(c), child_opacity)) {
                let radius = eff_radius;
                ctx.frame.fill_rounded_rect(rx, ry, rw, rh, radius, bg);
            }
            // Clip all canvas draw commands to the node's layout rect.
            ctx.frame.push_layer(rx, ry, rw, rh);
            // A partial repaint that misses the canvas skips its commands: turning a busy drawing into geometry
            // (strokes, shadows, glyph outlines) costs far more than the few pixels the repaint touches.
            let off_screen = ctx.frame.is_outside_damage(rx, ry, rw, rh);
            let easing = ctx.canvas_anim.contains_key(&id);
            if let Some(cmds) = ctx.canvas_anim.get(&id).or_else(|| ctx.canvas_cmds.get(&id)).filter(|_| !off_screen) {
                // A canvas repainted unchanged next to something that moves is blitted from a bitmap (see `canvas_cache`).
                // Only when the bitmap is exactly what drawing it would give: a partial repaint, a whole-pixel position, a
                // fully opaque node, and no easing in progress.
                // In physical pixels: at a display scale the canvas's rectangle is whole ones only sometimes, and the cache only serves then.
                let ps = ctx.ui_scale as f64;
                let (px_x, px_y, px_w, px_h) = (rx * ps, ry * ps, rw * ps, rh * ps);
                let at = [px_x.round() as i32, px_y.round() as i32, px_w.round() as i32, px_h.round() as i32];
                let whole = (px_x - at[0] as f64).abs() < 0.01 && (px_y - at[1] as f64).abs() < 0.01
                    && (px_w - at[2] as f64).abs() < 0.01 && (px_h - at[3] as f64).abs() < 0.01;
                let mut keep = false;
                if whole && !easing && child_opacity >= 0.999 && ctx.frame.is_partial() {
                    match ctx.canvas_pixels.plan(id, at, cmds) {
                        crate::canvas_cache::Plan::Blit(px) => {
                            ctx.frame.draw_premul_pixels(px, at[2] as u32, at[3] as u32, at[0], at[1]);
                            ctx.frame.pop_layer();
                            return;
                        }
                        crate::canvas_cache::Plan::PaintAndCache => keep = true,
                        crate::canvas_cache::Plan::Paint => {}
                    }
                }
                if keep {
                    // Drawn once on its own, then blitted: the same pixels, kept for the next repaint.
                    let px = crate::canvas_export::render_premul_scaled(
                        cmds, ctx.images, &mut *ctx.text_sys, &mut *ctx.label_cache,
                        at[2] as u32, at[3] as u32, peniko::kurbo::Affine::IDENTITY, None, ps,
                    );
                    ctx.frame.draw_premul_pixels(&px, at[2] as u32, at[3] as u32, at[0], at[1]);
                    ctx.canvas_pixels.store(id, px);
                } else {
                // The painter keeps the canvas's drawing state (transform, alpha, line style, ...) and closes
                // any clip or blend the list leaves open, so an unbalanced list cannot leak into the frame.
                crate::canvas_paint::Painter::new(
                    &mut *ctx.frame, &mut *ctx.text_sys, &mut *ctx.label_cache, ctx.images, (rx, ry), child_opacity,
                ).erasing_to(eff_bg).paint_all(cmds);
                }
            }
            ctx.frame.pop_layer();
        }

        NodeType::Canvas3D => {
            #[cfg(feature = "canvas3d")]
            {
                if let Some(bg) = eff_bg.map(|c| apply_opacity(rgba_to_vello(c), child_opacity)) {
                    ctx.frame.fill_rect(rx, ry, rw, rh, bg);
                }
                ctx.canvas3d_overlays.push((id, rx as f32 * ctx.ui_scale, ry as f32 * ctx.ui_scale, rw as f32 * ctx.ui_scale, rh as f32 * ctx.ui_scale));
            }
        }
        NodeType::WebView => {
            #[cfg(feature = "webview")]
            {
                ctx.webview_overlays.push((id, rx as f32 * ctx.ui_scale, ry as f32 * ctx.ui_scale, rw as f32 * ctx.ui_scale, rh as f32 * ctx.ui_scale));
            }
        }
        NodeType::Camera => {
            if let Some(handle_id) = node.props.camera_handle {
                if let Some(stream) = ctx.camera_streams.get(&handle_id) {
                    if let Some(img) = &stream.latest_image {
                        let mirror = node.props.mirror.unwrap_or(false);
                        let iw = img.width  as f64;
                        let ih = img.height as f64;
                        let sx = rw / iw;
                        let sy = rh / ih;
                        let transform = if mirror {
                            glyx_renderer::peniko::kurbo::Affine::new([-sx, 0.0, 0.0, sy, rx + rw, ry])
                        } else {
                            glyx_renderer::peniko::kurbo::Affine::new([sx, 0.0, 0.0, sy, rx, ry])
                        };
                        ctx.frame.push_layer(rx, ry, rw, rh);
                        ctx.frame.draw_frame_image(img, transform);
                        ctx.frame.pop_layer();
                    } else {
                        ctx.frame.fill_rect(rx, ry, rw, rh,
                            apply_opacity(peniko::Color::from_rgba8(0, 0, 0, 255), child_opacity));
                    }
                }
            }
        }
        NodeType::Video => {
            // Draw the latest decoded video frame. Frames are pushed by the decode thread
            // at the video's natural FPS via the glyx-media DLL decoder.
            if let Some(handle_id) = node.props.video_handle {
                if let Some(stream) = ctx.video_streams.get(&handle_id) {
                    // Tell the decoder what size this is shown at, so it hands over frames of that size (see `OpenVideo`).
                    stream.target_size.store((u64::from(rw.round().max(1.0) as u32) << 32) | u64::from(rh.round().max(1.0) as u32), std::sync::atomic::Ordering::Relaxed);
                    if let Some(img) = &stream.latest_image {
                        let iw = img.width  as f64;
                        let ih = img.height as f64;
                        let sx = rw / iw;
                        let sy = rh / ih;
                        let transform = glyx_renderer::peniko::kurbo::Affine::new([sx, 0.0, 0.0, sy, rx, ry]);
                        ctx.frame.push_layer(rx, ry, rw, rh);
                        ctx.frame.draw_frame_image(img, transform);
                        ctx.frame.pop_layer();
                    } else {
                        // No frame yet — draw a black placeholder.
                        ctx.frame.fill_rect(rx, ry, rw, rh,
                            apply_opacity(peniko::Color::from_rgba8(0, 0, 0, 255), child_opacity));
                    }
                }
            }
        }

        NodeType::RepaintBoundary => {
            // ── RepaintBoundary fast path ────────────────────────────────────
            // The dirty marking system ensures that when any descendant of this
            // node changes, the boundary node itself is also placed in
            // dirty_subtrees.  So if `id` is absent from dirty_subtrees (and
            // dirty_subtrees is non-empty = selective render mode), the entire
            // subtree is guaranteed clean: replay the cached fragment and skip
            // all traversal.
            if ctx.frame.supports_caching()
                && !ctx.dirty_subtrees.is_empty()
                && !ctx.dirty_subtrees.contains(&id)
            {
                if let Some(cached) = ctx.boundary_cache.remove(&id) {
                    ctx.frame.append_scene(&cached, None);
                    ctx.boundary_cache_new.insert(id, cached);
                    return;
                }
                // No cache yet (first frame) — fall through to full render.
            }

            let children = ctx.sorted_children(id);

            if ctx.frame.supports_caching() {
                // Dirty or first render: capture the subtree into a sub-Scene,
                // append it to the main scene, and store for next-frame replay.
                let parent_scene = ctx.frame.replace_scene(Scene::new());
                for child_id in children {
                    render_subtree(child_id, scroll_x, scroll_y, child_opacity, ctx);
                }
                let sub = ctx.frame.replace_scene(parent_scene);
                ctx.frame.append_scene(&sub, None);
                ctx.boundary_cache_new.insert(id, sub);
            } else {
                for child_id in children {
                    render_subtree(child_id, scroll_x, scroll_y, child_opacity, ctx);
                }
            }
        }
    }

    // ── Restore transform (append sub-scene with Affine) ────────────────
    if let Some((parent, affine)) = _transform_sub.take() {
        let sub = ctx.frame.replace_scene(parent);
        ctx.frame.append_scene(&sub, Some(affine));
    }
    if transform_pushed {
        ctx.frame.pop_transform();
    }

    // ── O4b: end capture — store fragment for next-frame replay ─────────
    // Restore the outer scene; the captured fragment is appended to it and
    // saved for clean-path replay in future frames.
    if let Some(outer_parent) = capture_parent {
        let captured = ctx.frame.replace_scene(outer_parent);
        ctx.frame.append_scene(&captured, None);
        ctx.scene_cache_new.insert(id, captured);
    }
}

/// Compute the scrollbar thumb rectangle for a node.
/// Returns `Some((thumb_x, thumb_y, thumb_width, thumb_height))` when content
/// overflows the viewport; returns `None` when no scrollbar is needed.
pub(crate) fn compute_scrollbar_thumb(
    // Node's visual rect (x, y, w, h) in window coordinates.
    rx: f64, ry: f64, rw: f64, rh: f64,
    // Current scroll offset in logical pixels.
    scroll_y: f64,
    // Total content height (max_child_bottom - node's unshifted y).
    content_height: f64,
    // Width of the scrollbar in logical pixels.
    bar_width: f64,
) -> Option<(f64, f64, f64, f64)> {
    let viewport_height = rh;
    // A zero/negative-height viewport (e.g. a transitional frame mid-layout,
    // such as a container swapping subtrees) has no track to draw a thumb
    // into — bail out instead of feeding `track_h = 0` into the clamp below,
    // which panics ("min > max") once `bar_width * 0.6 > 0`. Found via a real
    // crash switching a list from full-render to virtualized.
    if content_height <= viewport_height || viewport_height <= 0.0 {
        return None;
    }
    let track_x = rx + rw - bar_width;
    let track_y = ry;
    let track_h = rh;
    let thumb_ratio = viewport_height / content_height;
    let thumb_h = (track_h * thumb_ratio).clamp(bar_width * 0.6, track_h);
    let scroll_range = content_height - viewport_height;
    let pos_ratio = (scroll_y / scroll_range).clamp(0.0, 1.0);
    let thumb_y = track_y + (track_h - thumb_h) * pos_ratio;
    Some((track_x, thumb_y, bar_width, thumb_h))
}

/// The horizontal twin of [`compute_scrollbar_thumb`]: the thumb along the bottom edge, as
/// `(thumb_x, thumb_y, thumb_width, thumb_height)`, or `None` when the content fits.
pub(crate) fn compute_hscrollbar_thumb(
    rx: f64, ry: f64, rw: f64, rh: f64,
    // Current horizontal scroll offset in logical pixels.
    scroll_x: f64,
    // Total content width (furthest child right edge - the node's unshifted x).
    content_width: f64,
    bar_width: f64,
) -> Option<(f64, f64, f64, f64)> {
    if content_width <= rw || rw <= 0.0 {
        return None;
    }
    let track_y = ry + rh - bar_width;
    let thumb_w = (rw * (rw / content_width)).clamp((bar_width * 0.6).min(rw), rw);
    let pos_ratio = (scroll_x / (content_width - rw)).clamp(0.0, 1.0);
    Some((rx + (rw - thumb_w) * pos_ratio, track_y, thumb_w, bar_width))
}

/// Draw a horizontal scrollbar along the bottom of a clipped node.
fn draw_hscrollbar(
    rx: f64, ry: f64, rw: f64, rh: f64,
    scroll_x: f64,
    content_width: f64,
    bar_width: f64,
    bar_color: peniko::Color,
    frame: &mut AnyFrame,
) {
    let Some((tx, ty, tw, th)) = compute_hscrollbar_thumb(rx, ry, rw, rh, scroll_x, content_width, bar_width)
    else { return };
    frame.fill_rounded_rect(rx, ty, rw, th, bar_width * 0.5, bar_color.multiply_alpha(0.3));
    frame.fill_rounded_rect(tx, ty, tw, th, bar_width * 0.5, bar_color);
}

/// Draw a vertical scrollbar for a clipped node.
fn draw_scrollbar(
    rx: f64, ry: f64, rw: f64, rh: f64,
    scroll_y: f64,
    content_height: f64,
    bar_width: f64,
    bar_color: peniko::Color,
    frame: &mut AnyFrame,
) {
    let Some((tx, ty, tw, th)) = compute_scrollbar_thumb(rx, ry, rw, rh, scroll_y, content_height, bar_width)
    else { return };

    // Track background: the viewport's full height, so it stays put while the thumb moves (it was drawn from the thumb's top, so it slid
    // with it and was clipped by the viewport; `scroll_blit` relies on it not moving).
    let track_color = bar_color.multiply_alpha(0.3);
    frame.fill_rounded_rect(tx, ry, tw, rh, bar_width * 0.5, track_color);

    // Thumb
    frame.fill_rounded_rect(tx, ty, tw, th, bar_width * 0.5, bar_color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_scrollbar_thumb_does_not_panic_on_a_zero_height_viewport() {
        // Reproduces a real crash: a transitional render frame (e.g. a
        // container swapping subtrees, like VirtualizedList replacing a
        // plain View) can momentarily report `rh = 0.0` while
        // `content_height` is still positive. `clamp(bar_width * 0.6, 0.0)`
        // then panics with "min > max" once `bar_width > 0`.
        let result = compute_scrollbar_thumb(0.0, 0.0, 440.0, 0.0, 0.0, 100.0, 8.0);
        assert_eq!(result, None);
    }

    #[test]
    fn compute_scrollbar_thumb_does_not_panic_on_a_negative_height_viewport() {
        let result = compute_scrollbar_thumb(0.0, 0.0, 440.0, -5.0, 0.0, 100.0, 8.0);
        assert_eq!(result, None);
    }

    #[test]
    fn the_horizontal_thumb_tracks_the_offset_along_the_bottom_edge() {
        // 200 wide viewport over 800 of content: a quarter-width thumb that starts flush left...
        let (x, y, w, h) = compute_hscrollbar_thumb(10.0, 20.0, 200.0, 100.0, 0.0, 800.0, 8.0).unwrap();
        assert_eq!((x, y, w, h), (10.0, 112.0, 50.0, 8.0));
        // ...and ends flush right at the maximum offset (800 - 200).
        let (x, _, w, _) = compute_hscrollbar_thumb(10.0, 20.0, 200.0, 100.0, 600.0, 800.0, 8.0).unwrap();
        assert_eq!(x + w, 210.0);
        // Content that fits, or an empty viewport, draws nothing.
        assert_eq!(compute_hscrollbar_thumb(0.0, 0.0, 200.0, 100.0, 0.0, 200.0, 8.0), None);
        assert_eq!(compute_hscrollbar_thumb(0.0, 0.0, 0.0, 100.0, 0.0, 200.0, 8.0), None);
    }

    #[test]
    fn compute_scrollbar_thumb_still_computes_a_normal_thumb() {
        let result = compute_scrollbar_thumb(0.0, 0.0, 440.0, 140.0, 0.0, 400.0, 8.0);
        assert!(result.is_some());
    }
}
