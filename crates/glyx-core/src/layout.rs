use super::*;
use smallvec::SmallVec;
use taffy::prelude::*;
use taffy::{GridTemplateRepetition, MinMax};

pub(super) fn to_taffy_style(node_type: &NodeType, props: &NodeProps) -> taffy::prelude::Style {
    use taffy::prelude::*;

    // Helpers to convert our LengthValue → Taffy types.
    let to_dim = |v: LengthValue| -> Dimension {
        match v {
            LengthValue::Px(px)    => Dimension::length(px),
            LengthValue::Percent(p) => Dimension::percent(p),
        }
    };
    let to_lp = |v: LengthValue| -> LengthPercentage {
        match v {
            LengthValue::Px(px)    => LengthPercentage::length(px),
            LengthValue::Percent(p) => LengthPercentage::percent(p),
        }
    };
    let to_lpa = |v: LengthValue| -> LengthPercentageAuto {
        match v {
            LengthValue::Px(px)    => LengthPercentageAuto::length(px),
            LengthValue::Percent(p) => LengthPercentageAuto::percent(p),
        }
    };

    match node_type {
        // RepaintBoundary is a transparent container — same flex/grid layout as View.
        NodeType::View | NodeType::RepaintBoundary => {
            let display = match props.display.as_deref() {
                Some("grid") => Display::Grid,
                Some("none") => Display::None,
                _            => Display::Flex,
            };
            let mut style = Style {
                display,
                flex_direction: match props.flex_direction.as_deref() {
                    Some("row")            => FlexDirection::Row,
                    Some("row-reverse")    => FlexDirection::RowReverse,
                    Some("column-reverse") => FlexDirection::ColumnReverse,
                    _                      => FlexDirection::Column,
                },
                justify_content: match props.justify_content.as_deref() {
                    Some("flex-start")    => Some(JustifyContent::FlexStart),
                    Some("flex-end")      => Some(JustifyContent::FlexEnd),
                    Some("center")        => Some(JustifyContent::Center),
                    Some("space-between") => Some(JustifyContent::SpaceBetween),
                    Some("space-around")  => Some(JustifyContent::SpaceAround),
                    Some("space-evenly")  => Some(JustifyContent::SpaceEvenly),
                    _                     => Some(JustifyContent::FlexStart),  // CSS default
                },
                align_items: match props.align_items.as_deref() {
                    Some("flex-start") => Some(AlignItems::FlexStart),
                    Some("flex-end")   => Some(AlignItems::FlexEnd),
                    Some("center")     => Some(AlignItems::Center),
                    Some("stretch")    => Some(AlignItems::Stretch),
                    Some("baseline")   => Some(AlignItems::Baseline),
                    _                  => Some(AlignItems::Stretch),  // CSS default
                },
                ..Default::default()
            };

            if let Some(bs) = props.box_sizing.as_deref() {
                style.box_sizing = match bs {
                    "border-box" => BoxSizing::BorderBox,
                    _            => BoxSizing::ContentBox,
                };
            }

            if let Some(w) = props.width  { style.size.width  = to_dim(w); }
            if let Some(h) = props.height { style.size.height = to_dim(h); }

            // ── Margin ────────────────────────────────────────────────────
            // Precedence: per-side > horizontal/vertical shorthand > uniform.
            // Default is 0 (CSS default). NOTE: do NOT default to `auto` — auto
            // margins absorb flex free space and override the parent's
            // justifyContent/alignItems, which silently breaks centering of
            // child Views (checkbox indicators, switch knobs, etc.).
            let m  = props.margin;
            let mh = props.margin_horizontal;
            let mv = props.margin_vertical;
            let zero_a = LengthPercentageAuto::length(0.0);
            style.margin = Rect {
                left:   props.margin_left.or(mh).or(m).map_or(zero_a, to_lpa),
                right:  props.margin_right.or(mh).or(m).map_or(zero_a, to_lpa),
                top:    props.margin_top.or(mv).or(m).map_or(zero_a, to_lpa),
                bottom: props.margin_bottom.or(mv).or(m).map_or(zero_a, to_lpa),
            };

            // ── Padding ───────────────────────────────────────────────────
            // Precedence: per-side > horizontal/vertical shorthand > uniform.
            let p  = props.padding;
            let ph = props.padding_horizontal;
            let pv = props.padding_vertical;
            let zero_p = LengthPercentage::length(0.0);
            style.padding = Rect {
                left:   props.padding_left.or(ph).or(p).map_or(zero_p, to_lp),
                right:  props.padding_right.or(ph).or(p).map_or(zero_p, to_lp),
                top:    props.padding_top.or(pv).or(p).map_or(zero_p, to_lp),
                bottom: props.padding_bottom.or(pv).or(p).map_or(zero_p, to_lp),
            };

            // ── Min / max dimensions ──────────────────────────────────────
            if let Some(v) = props.min_width  { style.min_size.width  = to_dim(v); }
            if let Some(v) = props.min_height { style.min_size.height = to_dim(v); }
            if let Some(v) = props.max_width  { style.max_size.width  = to_dim(v); }
            if let Some(v) = props.max_height { style.max_size.height = to_dim(v); }

            // ── Overflow ──────────────────────────────────────────────────
            // Clip containers (ScrollView sets clip:true) must use
            // Overflow::Hidden, not Clip: Taffy only zeroes the automatic
            // min-content size for Hidden/Scroll.  With Visible/Clip a flex:1
            // ScrollView can never shrink below its content, blowing the
            // whole flex chain past the window (no overflow → no scrolling).
            let clips = props.clip.unwrap_or(false)
                || matches!(props.overflow.as_deref(), Some("hidden") | Some("scroll"));
            let ov = if clips { taffy::style::Overflow::Hidden } else { taffy::style::Overflow::Visible };
            style.overflow = taffy::geometry::Point { x: ov, y: ov };

            if let Some(g) = props.gap {
                let d = to_lp(g);
                style.gap = Size { width: d, height: d };
            }

            if let Some(f) = props.flex {
                // React Native semantics: `flex: N` = grow N, shrink 1, basis 0,
                // and NO automatic minimum size (Yoga has no CSS auto-min rule).
                // Without this, a flex:1 chain containing a tall ScrollView can
                // never shrink below its content and overflows the window.
                style.flex_grow   = f;
                style.flex_shrink = 1.0;
                style.flex_basis  = Dimension::length(0.0);
                if props.min_width.is_none()  { style.min_size.width  = Dimension::length(0.0); }
                if props.min_height.is_none() { style.min_size.height = Dimension::length(0.0); }
            }

            // ── Flex item overrides ───────────────────────────────────────
            if let Some(g) = props.flex_grow   { style.flex_grow   = g; }
            if let Some(s) = props.flex_shrink { style.flex_shrink = s; }
            if let Some(b) = props.flex_basis  { style.flex_basis  = to_dim(b); }

            style.flex_wrap = match props.flex_wrap.as_deref() {
                Some("wrap")         => FlexWrap::Wrap,
                Some("wrap-reverse") => FlexWrap::WrapReverse,
                _                    => FlexWrap::NoWrap,
            };

            // ── Item-level alignment overrides ────────────────────────────
            let parse_align_self = |s: &str| -> AlignSelf {
                match s {
                    "flex-start" => AlignSelf::FlexStart,
                    "flex-end"   => AlignSelf::FlexEnd,
                    "center"     => AlignSelf::Center,
                    "baseline"   => AlignSelf::Baseline,
                    "stretch"    => AlignSelf::Stretch,
                    _            => AlignSelf::Start,
                }
            };
            if let Some(a) = props.align_self.as_deref() {
                style.align_self = Some(parse_align_self(a));
            }
            if let Some(a) = props.align_content.as_deref() {
                style.align_content = Some(match a {
                    "flex-start"     => AlignContent::FlexStart,
                    "flex-end"       => AlignContent::FlexEnd,
                    "center"         => AlignContent::Center,
                    "space-between"  => AlignContent::SpaceBetween,
                    "space-around"   => AlignContent::SpaceAround,
                    "space-evenly"   => AlignContent::SpaceEvenly,
                    "stretch"        => AlignContent::Stretch,
                    _                => AlignContent::Start,
                });
            }
            // justify-self and justify-items are grid-only in Taffy —
            // still set them so they work when grid is enabled.
            if let Some(a) = props.justify_self.as_deref() {
                style.justify_self = Some(parse_align_self(a));
            }
            if let Some(a) = props.justify_items.as_deref() {
                let v = match a {
                    "flex-start" => AlignItems::FlexStart,
                    "flex-end"   => AlignItems::FlexEnd,
                    "center"     => AlignItems::Center,
                    "baseline"   => AlignItems::Baseline,
                    "stretch"    => AlignItems::Stretch,
                    _            => AlignItems::Start,
                };
                style.justify_items = Some(v);
            }

            // ── Position (absolute/relative) ──────────────────────────────
            style.position = match props.position.as_deref() {
                Some("absolute") => Position::Absolute,
                _                => Position::Relative,
            };

            // ── Inset (top/left/right/bottom) ────────────────────────────
            style.inset = Rect {
                top:    props.top.map_or(LengthPercentageAuto::auto(), to_lpa),
                left:   props.left.map_or(LengthPercentageAuto::auto(), to_lpa),
                right:  props.right.map_or(LengthPercentageAuto::auto(), to_lpa),
                bottom: props.bottom.map_or(LengthPercentageAuto::auto(), to_lpa),
            };

            // ── CSS Grid ────────────────────────────────────────────
            if display == Display::Grid {
                if let Some(s) = props.grid_template_columns.as_deref() {
                    if let Some(tracks) = parse_grid_template_string(s) {
                        style.grid_template_columns = tracks;
                    }
                }
                if let Some(s) = props.grid_template_rows.as_deref() {
                    if let Some(tracks) = parse_grid_template_string(s) {
                        style.grid_template_rows = tracks;
                    }
                }
                // CSS Grid default: items fill their grid area. Only apply when
                // the user hasn't set an explicit `justify_items` prop.
                if props.justify_items.is_none() {
                    style.justify_items = Some(AlignItems::Stretch);
                }
            }
            // Child grid placement — set on any View (only takes effect inside a grid parent).
            if let Some(s) = props.grid_column.as_deref() {
                style.grid_column = parse_grid_placement_line(s);
            }
            if let Some(s) = props.grid_row.as_deref() {
                style.grid_row = parse_grid_placement_line(s);
            }

            style
        }
        NodeType::Text | NodeType::Image | NodeType::Canvas | NodeType::Canvas3D | NodeType::Camera | NodeType::Video | NodeType::WebView => {
            let mut style = taffy::prelude::Style::default();
            if let Some(w) = props.width  { style.size.width  = to_dim(w); }
            if let Some(h) = props.height { style.size.height = to_dim(h); }

            // ── Flex participation (Text/Image as flex items) ─────────────
            // Allows `flex: 1` and `flexShrink` on Text nodes in row/column
            // containers, matching CSS where inline content participates in flex.
            if let Some(f) = props.flex        { style.flex_grow   = f; }
            if let Some(g) = props.flex_grow   { style.flex_grow   = g; }
            if let Some(s) = props.flex_shrink { style.flex_shrink = s; }
            if let Some(b) = props.flex_basis  { style.flex_basis  = to_dim(b); }
            if let Some(s) = props.align_self.as_deref() {
                style.align_self = match s {
                    "flex-start" => Some(AlignSelf::FlexStart),
                    "flex-end"   => Some(AlignSelf::FlexEnd),
                    "center"     => Some(AlignSelf::Center),
                    "stretch"    => Some(AlignSelf::Stretch),
                    _            => None,
                };
            }

            // ── Margin ────────────────────────────────────────────────────
            // Text/Image/etc. default to zero margin — `margin: auto` on a leaf
            // node absorbs flex space and breaks parent `alignItems: center`.
            let m  = props.margin;
            let mh = props.margin_horizontal;
            let mv = props.margin_vertical;
            let zero = LengthPercentageAuto::length(0.0);
            style.margin = Rect {
                left:   props.margin_left.or(mh).or(m).map_or(zero, to_lpa),
                right:  props.margin_right.or(mh).or(m).map_or(zero, to_lpa),
                top:    props.margin_top.or(mv).or(m).map_or(zero, to_lpa),
                bottom: props.margin_bottom.or(mv).or(m).map_or(zero, to_lpa),
            };

            // ── Position (absolute/relative) ──────────────────────────────
            style.position = match props.position.as_deref() {
                Some("absolute") => Position::Absolute,
                _                => Position::Relative,
            };
            // ── Inset (top/left/right/bottom) ────────────────────────────
            style.inset = Rect {
                top:    props.top.map_or(LengthPercentageAuto::auto(), to_lpa),
                left:   props.left.map_or(LengthPercentageAuto::auto(), to_lpa),
                right:  props.right.map_or(LengthPercentageAuto::auto(), to_lpa),
                bottom: props.bottom.map_or(LengthPercentageAuto::auto(), to_lpa),
            };

            style
        }
    }
}

pub(crate) fn rebuild_layout_from_scene(
    layout:  &mut LayoutTree,
    nodes:   &mut glyx_runtime::IdMap<u32, JsNode>,
    root_id: u32,
) {
    *layout = LayoutTree::new();
    for node in nodes.values_mut() {
        node.layout_id = None;
    }

    fn build_subtree(
        layout: &mut LayoutTree,
        nodes:  &mut glyx_runtime::IdMap<u32, JsNode>,
        id:     u32,
    ) -> Option<NodeId> {
        let (node_type, props, children) = {
            let node = nodes.get(&id)?;
            (node.node_type.clone(), node.props.clone(),
             node.children.iter().copied().collect::<SmallVec<[u32; 4]>>())
        };
        let style = to_taffy_style(&node_type, &props);

        let mut child_ids = Vec::new();
        for child in children {
            if let Some(cid) = build_subtree(layout, nodes, child) {
                child_ids.push(cid);
            }
        }

        let layout_id = if !child_ids.is_empty() {
            layout.add_container(style, &child_ids, Some(format!("js-{}", id))).ok()?
        } else {
            match node_type {
                NodeType::Text => {
                    let font_size = props.font_size.unwrap_or(16.0);
                    // ~1.4× font-size is a reliable approximation of Parley's
                    // line height for the default font (matches browser 1.2–1.5 range).
                    let max_height = props.number_of_lines
                        .map(|n| n as f32 * font_size * 1.4);
                    let ctx = TextMeasureCtx {
                        text: props.text.clone().unwrap_or_default(),
                        font_size,
                        max_height,
                        bold:   glyx_runtime::text_props::is_bold(props.font_weight.as_deref()),
                        italic: props.font_style.as_deref()  == Some("italic"),
                        line_height: props.line_height,
                        font_family: glyx_runtime::text_props::font_id(&props),
                        single_line: props.text_scroll_x.is_some(),
                    };
                    layout.add_text_node(style, ctx, Some(format!("js-{}", id))).ok()?
                }
                NodeType::View | NodeType::Image | NodeType::Canvas | NodeType::Canvas3D | NodeType::Camera | NodeType::Video | NodeType::RepaintBoundary | NodeType::WebView => {
                    layout.add_node(style, Some(format!("js-{}", id))).ok()?
                }
            }
        };

        if let Some(node) = nodes.get_mut(&id) {
            node.layout_id = Some(layout_id);
        }
        Some(layout_id)
    }

    if let Some(content_root) = build_subtree(layout, nodes, root_id) {
        // Root wrapper: stretch children to fill the full window width.
        // flex_column uses align_items:center which shrinks app to content width.
        let root_style = {
            let mut s = flex_column(0.0);
            s.align_items = Some(AlignItems::Stretch);
            s.justify_content = Some(JustifyContent::FlexStart);
            s
        };
        if let Ok(wrapper_id) = layout
            .add_container(root_style, &[content_root], Some("js-root".into()))
        {
            layout.set_root(wrapper_id);
        }
    }
}

/// Brings the layout tree in line with the scene after nodes were added, removed or moved, without throwing the tree away: new nodes get a
/// layout node, removed ones lose theirs, and every container's children are set to its JS children where they differ. Taffy keeps what it has
/// cached for the nodes that did not change, so a virtualized list that scrolls by a few rows lays out the rows that came in and the path
/// above them, not the whole window (the full rebuild plus a layout with nothing cached was about 5 ms for the 1300 nodes of `big-table`).
///
/// Returns `false` when it cannot (no layout yet, the root changed), and the caller rebuilds from scratch; so does a tree that has gathered
/// more than twice as many layout nodes as there are scene nodes (the detached children of removed nodes), to bound what is held.
pub(crate) fn sync_layout_structure(
    layout:  &mut LayoutTree,
    nodes:   &mut glyx_runtime::IdMap<u32, JsNode>,
    root_id: u32,
    removed: &mut Vec<taffy::NodeId>,
) -> bool {
    let Some(wrapper) = layout.root() else { return false };
    let Some(root_lid) = nodes.get(&root_id).and_then(|n| n.layout_id) else { return false };
    if layout.children(wrapper).map_or(true, |c| c != [root_lid]) { return false; }
    if layout.node_count() > 2 * nodes.len() + 64 { return false; }

    for lid in removed.drain(..) {
        let _ = layout.remove(lid);
    }

    // The nodes reachable from the root, parents before children.
    let mut order: Vec<u32> = Vec::with_capacity(nodes.len());
    let mut stack = vec![root_id];
    while let Some(id) = stack.pop() {
        let Some(node) = nodes.get(&id) else { continue };
        order.push(id);
        stack.extend(node.children.iter().rev().copied());
        if order.len() > nodes.len() { return false; } // a cycle in the scene: let the rebuild deal with it
    }

    // A layout node for each that has none yet (as a leaf; its children are set below).
    for &id in &order {
        let Some(node) = nodes.get(&id) else { continue };
        if node.layout_id.is_some() { continue; }
        let style = to_taffy_style(&node.node_type, &node.props);
        let tag = Some(format!("js-{}", id));
        let lid = match node.node_type {
            NodeType::Text => {
                let props = &node.props;
                let font_size = props.font_size.unwrap_or(16.0);
                let ctx = TextMeasureCtx {
                    text: props.text.clone().unwrap_or_default(),
                    font_size,
                    max_height: props.number_of_lines.map(|n| n as f32 * font_size * 1.4),
                    bold:   glyx_runtime::text_props::is_bold(props.font_weight.as_deref()),
                    italic: props.font_style.as_deref() == Some("italic"),
                    line_height: props.line_height,
                    font_family: glyx_runtime::text_props::font_id(props),
                    single_line: props.text_scroll_x.is_some(),
                };
                layout.add_text_node(style, ctx, tag)
            }
            _ => layout.add_node(style, tag),
        };
        match lid {
            Ok(lid) => { if let Some(n) = nodes.get_mut(&id) { n.layout_id = Some(lid); } }
            Err(_) => return false,
        }
    }

    // Every container's children, where they differ from what the layout tree holds.
    for &id in &order {
        let Some(node) = nodes.get(&id) else { continue };
        let Some(lid) = node.layout_id else { continue };
        let want: SmallVec<[taffy::NodeId; 8]> = node.children.iter().filter_map(|c| nodes.get(c).and_then(|n| n.layout_id)).collect();
        match layout.children(lid) {
            Ok(have) if have.as_slice() == want.as_slice() => {}
            _ => { if layout.set_children(lid, &want).is_err() { return false; } }
        }
    }
    true
}

pub(crate) fn layout_props_changed(new: &NodeProps, old: &NodeProps) -> bool {
    new.width  != old.width || new.height != old.height ||
    new.flex   != old.flex || new.flex_direction != old.flex_direction ||
    new.justify_content != old.justify_content ||
    new.align_items != old.align_items ||
    new.padding != old.padding || new.padding_left != old.padding_left ||
    new.padding_right != old.padding_right || new.padding_top != old.padding_top ||
    new.padding_bottom != old.padding_bottom ||
    new.gap != old.gap ||
    new.text != old.text || new.font_size != old.font_size || new.number_of_lines != old.number_of_lines || new.font_weight != old.font_weight || new.font_style != old.font_style || new.line_height != old.line_height || new.text_scroll_x.is_some() != old.text_scroll_x.is_some() ||
    new.margin != old.margin || new.margin_left != old.margin_left ||
    new.margin_right != old.margin_right || new.margin_top != old.margin_top ||
    new.margin_bottom != old.margin_bottom ||
    new.min_width != old.min_width || new.min_height != old.min_height ||
    new.max_width != old.max_width || new.max_height != old.max_height ||
    new.overflow != old.overflow ||
    new.flex_grow != old.flex_grow || new.flex_shrink != old.flex_shrink ||
    new.flex_basis != old.flex_basis || new.flex_wrap != old.flex_wrap ||
    new.align_self != old.align_self || new.align_content != old.align_content ||
    new.justify_self != old.justify_self || new.justify_items != old.justify_items ||
    new.display != old.display ||
    new.grid_template_columns != old.grid_template_columns ||
    new.grid_template_rows != old.grid_template_rows ||
    new.grid_column != old.grid_column ||
    new.grid_row != old.grid_row ||
    new.position != old.position ||
    new.top != old.top || new.left != old.left ||
    new.right != old.right || new.bottom != old.bottom ||
    new.box_sizing != old.box_sizing
}

pub(crate) fn recompute_layout(state: &mut PerWindowState) {
    if !state.layout_dirty { return; }
    let Some(root_id) = state.js_root else { return };

    if state.layout_structure_dirty {
        // Tree structure changed (nodes added/removed/reparented): bring the layout tree in line with the scene, keeping what Taffy
        // has cached for the subtrees that did not change; a full rebuild only when that cannot be done (see `sync_layout_structure`).
        if !sync_layout_structure(&mut state.layout, &mut state.js_nodes, root_id, &mut state.layout_removed) {
            rebuild_layout_from_scene(&mut state.layout, &mut state.js_nodes, root_id);
            state.layout_removed.clear();
        }
        state.layout_structure_dirty = false;
    }
    // else: incremental path — set_style + mark_dirty already applied per-node in
    // apply_scene_commands; Taffy skips clean subtrees automatically.

    // The viewport in layout units: the surface's physical size, divided by the scale when the app asked for logical units.
    let w = crate::units::to_layout(state.gpu.width()  as f32, state.ui_scale);
    let h = crate::units::to_layout(state.gpu.height() as f32, state.ui_scale);

    // Framework guarantee: the layout root is always exactly the GPU viewport size.
    // This prevents child views from ever overflowing the window, even during the
    // one frame between a window resize and React re-rendering with new winW/winH.
    //
    // IMPORTANT: clamp BOTH the tree root and the js_root's own layout node —
    // they are different nodes (the tree root is a synthetic wrapper).  Clamping
    // only the wrapper lets the js_root grow to content height (auto sizing),
    // which silently breaks every flex:1 chain below it: ScrollViews size to
    // their content, never overflow, and scrolling/scrollbars are dead.
    let js_root_lid = state.js_root
        .and_then(|rid| state.js_nodes.get(&rid))
        .and_then(|n| n.layout_id);
    for lid in [state.layout.root(), js_root_lid].into_iter().flatten() {
        if let Ok(style) = state.layout.get_style(lid) {
            let need_w = Dimension::length(w);
            let need_h = Dimension::length(h);
            if style.size.width != need_w || style.size.height != need_h {
                let mut s = style;
                s.size.width  = need_w;
                s.size.height = need_h;
                let _ = state.layout.set_style(lid, s);
                let _ = state.layout.mark_dirty(lid);
            }
        }
    }

    let layout      = &mut state.layout;
    let text_sys    = &mut state.text_sys;
    let label_cache = &mut state.label_cache;
    let resolved    = &mut state.resolved;

    let result = layout.compute_with_measure(w, h, resolved, |known_dims, available, _id, ctx, _style| {
        use taffy::prelude::{AvailableSpace, Size};

        let Some(ctx) = ctx else {
            return Size::ZERO;
        };

        // CSS-like intrinsic sizing so Text auto-fits without an explicit width:
        //   Definite   → wrap to that width
        //   MaxContent → single line (natural width)
        //   MinContent → longest word (fully wrapped)  [max_width≈0 forces this]
        let max_w = match known_dims.width {
            Some(w) => w,
            None => match available.width {
                AvailableSpace::Definite(w) => w,
                AvailableSpace::MaxContent  => f32::MAX,
                AvailableSpace::MinContent  => 0.0,
            },
        };

        // Shares `render.rs`'s label cache instead of calling
        // `text_sys.measure_styled` (always reshapes, uncached). A single
        // Taffy layout pass calls this measure function several times per
        // text node with different candidate widths as flex resolution
        // converges (measured on examples/bench-app: ~7x per node for a
        // simple row layout) — most of those repeat an exact width already
        // asked for earlier in the SAME pass, which this cache now catches
        // (measured: 50-66% hit rate for a bounded set of live text nodes;
        // correctly 0% for a synthetic worst case with thousands of
        // simultaneously-live, all-unique strings — no cache size helps
        // text that's genuinely never repeated, and growing the cache to
        // fit that pathological case isn't worth it for typical apps).
        // `LabelKey` deliberately excludes color (render-only), so this is
        // safe to share as-is; matching `line_height` into the key is why
        // `TextMeasureCtx` carries it now — otherwise a node with an
        // explicit line height would key differently here than in
        // render.rs and the two paths would never share a hit.
        let key = LabelKey::new(&ctx.text, ctx.font_size, max_w, ctx.bold, ctx.italic, ctx.line_height).in_family(ctx.font_family);
        if label_cache.peek(&key).is_none() {
            let lbl = CachedLabel::new_in(
                text_sys, &ctx.text, ctx.font_size, max_w,
                [0, 0, 0, 255], // color is unused at measure time — draw-time only, not part of the key
                ctx.bold, ctx.italic, ctx.line_height, ctx.font_family,
            );
            label_cache.put(key, lbl);
        }
        let label = label_cache.get(&LabelKey::new(&ctx.text, ctx.font_size, max_w, ctx.bold, ctx.italic, ctx.line_height).in_family(ctx.font_family)).unwrap();
        // A single-line span keeps its trailing space ("Hello " + bold "world").
        let tw = if ctx.single_line { label.full_width } else { label.width } as f32;
        let th = label.text_height as f32;
        let (tw, th) = limited_text_size(tw, th, max_w, ctx.max_height);

        Size {
            width:  known_dims.width.unwrap_or(tw),
            height: known_dims.height.unwrap_or(th),
        }
    });

    match result {
        Ok(()) => {
            log::debug!("Layout computed: {} nodes", state.resolved.len());
            rebuild_resolved_index(&state.resolved, &mut state.resolved_by_id);
            for (js_id, node) in &state.js_nodes {
                if let Some(lid) = node.layout_id {
                    if let Some(rl) = state.resolved_rect(lid) {
                        state.runtime.update_layout(*js_id, rl.x, rl.y, rl.width, rl.height);
                    }
                }
            }
        }
        Err(e) => log::error!("Layout error: {}", e),
    }
    state.layout_dirty    = false;
    // `resolved` may have moved, and the raw rects just written above replaced the scroll-adjusted ones.
    state.layout_moved    = true;
    state.positions_stale = true;
}

/// Rebuild the `resolved_by_id` overlay from a freshly computed `resolved`
/// list. See `PerWindowState::resolved_by_id`'s doc comment for why this is
/// a `HashMap` keyed by the real `NodeId`, not a `Vec` indexed by
/// `usize::from(NodeId)` (that decodes to a slotmap `(version << 32) | idx`
/// value, not a small dense index — a raw-index `Vec` here previously
/// crashed the process trying to allocate ~86GB on the very first node).
fn rebuild_resolved_index(
    resolved: &[(NodeId, ResolvedLayout)],
    index:    &mut glyx_runtime::IdMap<NodeId, ResolvedLayout>,
) {
    index.clear();
    index.extend(resolved.iter().copied());
}

/// Whether a prop `scroll_walk` reads differs. Keep in step with that function: a prop it starts to read belongs here, or the
/// hit-testing rects stay stale after an update that changes only it.
pub(crate) fn position_props_changed(new: &NodeProps, old: &NodeProps) -> bool {
    new.hidden              != old.hidden
        || new.clip            != old.clip
        || new.overflow        != old.overflow
        || new.padding         != old.padding
        || new.scroll_offset_x != old.scroll_offset_x
        || new.scroll_offset_y != old.scroll_offset_y
}

/// Publish the scroll-adjusted, clipped rects hit-testing and `__glyx_getLayout` read. A no-op unless `positions_stale`.
pub(crate) fn update_scroll_positions(state: &mut PerWindowState) {
    if !state.positions_stale { return; }
    state.positions_stale = false;
    if let Some(root_id) = state.js_root {
        let layout_cache = state.runtime.layout_cache();
        let mut cache = layout_cache.lock();
        scroll_walk(root_id, &state.js_nodes, &state.resolved_by_id, 0.0, 0.0, None, &mut cache);
    }
}

/// [x, y, width, height] in screen space of the nearest clipping ancestor.
type ClipRect = Option<[f32; 4]>;

/// High-bit key marker: `id | CONTENT_HEIGHT_KEY` stores `[0,0,content_w,content_h]`
/// for clip (scroll) nodes.  Node ids are a small counter, so the high bit
/// never collides with a real id.
pub(crate) const CONTENT_HEIGHT_KEY: u32 = 0x8000_0000;

/// High-bit key marker: `id | UNCLIPPED_KEY` stores the node's on-screen rect
/// BEFORE intersection with its clip ancestor — `[x, y, w, h]`, scroll-adjusted
/// but not clipped. The plain `id` entry is deliberately clipped (a node
/// half-scrolled out of a ScrollView must only be clickable where visible),
/// but that moves a clipped node's reported `x/y` to the clip edge, so any
/// JS math measuring from the node's real origin (text hit-testing, caret
/// placement) lands on the wrong line/character. Only present while clipping
/// actually changed the rect; `__glyx_getLayout` falls back to the plain
/// entry otherwise. Mirrored as a literal in both engines' `__glyx_getLayout`
/// bindings (glyx-runtime can't depend on glyx-core).
pub(crate) const UNCLIPPED_KEY: u32 = 0x4000_0000;

/// Nearest ancestor of `id` that clips/scrolls its children (`clip: true` or
/// `overflow: hidden|scroll`), or `None` if `id` isn't inside one. Depth-bounded
/// by `js_nodes.len()` — same cycle-guard pattern as `scene.rs`'s
/// `outermost_scrolled_ancestor` (a parent-pointer cycle would otherwise spin
/// this forever); unlike that function, this wants the NEAREST scrollable
/// ancestor regardless of its current offset (matches `events.ts`'s
/// `findScrollTarget`, which this mirrors on the native side).
fn nearest_scroll_container(
    nodes: &glyx_runtime::IdMap<u32, JsNode>,
    id: u32,
) -> Option<u32> {
    let mut cur = id;
    for _ in 0..nodes.len() {
        let parent_id = nodes.get(&cur)?.parent?;
        let parent = nodes.get(&parent_id)?;
        let overflows = matches!(parent.props.overflow.as_deref(), Some("hidden" | "scroll"));
        if parent.props.clip.unwrap_or(false) || overflows {
            return Some(parent_id);
        }
        cur = parent_id;
    }
    None
}

/// Reveal margin (px): a just-visible-at-the-exact-edge item still reads as
/// "cut off" to a user, so land it slightly inside the viewport instead of
/// flush against it.
const SCROLL_REVEAL_MARGIN: f32 = 8.0;

/// Computes the scroll adjustment needed to bring `focus_id` into view
/// inside its nearest scrollable ancestor, or `None` if it's already fully
/// visible (or not inside a scrollable ancestor, or not laid out yet).
/// Pure function over raw data so it's unit-testable without a full
/// `PerWindowState`/`JsRuntime` — see `scroll_reveal_target` below for the
/// thin wrapper that supplies those from real state, and the tests module
/// for coverage.
///
/// Deliberately works in RAW (unscrolled) Taffy-rect space, not the
/// scroll-adjusted hit-test cache `scroll_walk` publishes (the one
/// `__glyx_getLayout` reads) — an earlier version of this function used
/// that cache and could never actually fire: `scroll_walk` stores nodes
/// currently outside the clip viewport as an off-screen sentinel rect
/// (`[-9999, -9999, 0, 0]`), and stores PARTIALLY visible nodes intersected
/// with the viewport — meaning a node needing a reveal either read as
/// impossibly far away (sentinel) or as already exactly flush with the
/// viewport edge (post-intersection), and the "already visible" check
/// swallowed both cases. Raw rects don't have this problem: they're the
/// same rects the scrollbar-drag hit-test already uses for exactly this
/// reason (see `try_start_scrollbar_drag` in `lib.rs`).
///
/// Only `max_scroll` still comes from `scroll_walk`'s cache (the
/// `CONTENT_HEIGHT_KEY` entry) — that computation (from raw child rects
/// too) has no equivalent staleness problem and there's no reason to
/// duplicate it.
///
/// Returns `Some((scroll_container_id, new_scroll_offset_y))` — the caller
/// pushes this as `InputEvent::ScrollIntoView`, which JS applies via the
/// exact same `onAbsoluteScroll` path `ScrollbarDrag` already uses, so no
/// new scroll-clamping logic exists on the JS side.
fn scroll_reveal_target_impl(
    nodes: &glyx_runtime::IdMap<u32, JsNode>,
    resolved: &glyx_runtime::IdMap<NodeId, ResolvedLayout>,
    cache: &glyx_runtime::IdMap<u32, [f32; 4]>,
    focus_id: u32,
) -> Option<(u32, f32)> {
    let scroll_id = nearest_scroll_container(nodes, focus_id)?;
    let container = nodes.get(&scroll_id)?;
    let current = container.props.scroll_offset_y.unwrap_or(0.0);

    let focus_node = nodes.get(&focus_id)?;
    let focus_rl = resolved.get(&focus_node.layout_id?)?;
    let container_rl = resolved.get(&container.layout_id?)?;

    // Content-space position: raw focus position relative to the
    // container's raw top. No intervening-ancestor scroll to account for
    // here — `scroll_id` is the NEAREST scrollable ancestor, so by
    // definition nothing between `focus_id` and it can itself be
    // scrollable (a closer one would have been picked instead). Revealing
    // through a chain of MULTIPLE nested scrollables (this container is
    // itself scrolled inside an outer one) is out of scope here — see
    // Work Item 12's nested-reveal follow-up.
    let content_top    = focus_rl.y as f64 - container_rl.y as f64;
    let content_bottom = content_top + focus_rl.height as f64;

    let viewport_top    = current as f64;
    let viewport_bottom = viewport_top + container_rl.height as f64;
    let margin = SCROLL_REVEAL_MARGIN as f64;

    let max_scroll = cache
        .get(&(scroll_id | CONTENT_HEIGHT_KEY))
        .map(|ch| (ch[3] as f64 - container_rl.height as f64).max(0.0))
        .unwrap_or(f64::MAX);

    let target = if content_top < viewport_top {
        content_top - margin
    } else if content_bottom > viewport_bottom {
        content_bottom + margin - container_rl.height as f64
    } else {
        return None; // already fully visible
    };
    let new_offset = target.clamp(0.0, max_scroll) as f32;
    // Sub-pixel/no-op guard: avoids pushing a scroll event (and the resulting
    // JS re-render) for a correction too small to matter, and avoids ever
    // firing when nothing actually changes (e.g. re-focusing the same node).
    if (new_offset - current).abs() < 0.5 {
        return None;
    }
    Some((scroll_id, new_offset))
}

/// The nearest ancestor of `id` that scrolls sideways (a clipping node carrying `scroll_offset_x`). It is
/// not necessarily the nearest scroll container: a vertical list can sit inside a horizontal pane.
fn nearest_x_scroll_container(
    nodes: &glyx_runtime::IdMap<u32, JsNode>,
    id: u32,
) -> Option<u32> {
    let mut cur = id;
    for _ in 0..nodes.len() {
        let parent_id = nodes.get(&cur)?.parent?;
        let parent = nodes.get(&parent_id)?;
        let overflows = matches!(parent.props.overflow.as_deref(), Some("hidden" | "scroll"));
        if (parent.props.clip.unwrap_or(false) || overflows) && parent.props.scroll_offset_x.is_some() {
            return Some(parent_id);
        }
        cur = parent_id;
    }
    None
}

/// The horizontal twin of [`scroll_reveal_target_impl`]: the offset that brings `focus_id` into view in
/// its nearest sideways-scrolling ancestor, from raw rects and the content width the walk published.
fn scroll_reveal_target_x_impl(
    nodes: &glyx_runtime::IdMap<u32, JsNode>,
    resolved: &glyx_runtime::IdMap<NodeId, ResolvedLayout>,
    cache: &glyx_runtime::IdMap<u32, [f32; 4]>,
    focus_id: u32,
) -> Option<(u32, f32)> {
    let scroll_id = nearest_x_scroll_container(nodes, focus_id)?;
    let container = nodes.get(&scroll_id)?;
    let current = container.props.scroll_offset_x.unwrap_or(0.0);

    let focus_rl = resolved.get(&nodes.get(&focus_id)?.layout_id?)?;
    let container_rl = resolved.get(&container.layout_id?)?;

    let content_left  = focus_rl.x as f64 - container_rl.x as f64;
    let content_right = content_left + focus_rl.width as f64;
    let viewport_left  = current as f64;
    let viewport_right = viewport_left + container_rl.width as f64;
    let margin = SCROLL_REVEAL_MARGIN as f64;

    let max_scroll = cache
        .get(&(scroll_id | CONTENT_HEIGHT_KEY))
        .map(|c| (c[2] as f64 - container_rl.width as f64).max(0.0))
        .unwrap_or(f64::MAX);

    let target = if content_left < viewport_left {
        content_left - margin
    } else if content_right > viewport_right {
        content_right + margin - container_rl.width as f64
    } else {
        return None; // already fully visible
    };
    let new_offset = target.clamp(0.0, max_scroll) as f32;
    if (new_offset - current).abs() < 0.5 {
        return None;
    }
    Some((scroll_id, new_offset))
}

pub(crate) fn scroll_reveal_target_x(state: &PerWindowState, focus_id: u32) -> Option<(u32, f32)> {
    let layout_cache = state.runtime.layout_cache();
    let cache = layout_cache.lock();
    scroll_reveal_target_x_impl(&state.js_nodes, &state.resolved_by_id, &cache, focus_id)
}

pub(crate) fn scroll_reveal_target(state: &PerWindowState, focus_id: u32) -> Option<(u32, f32)> {
    let layout_cache = state.runtime.layout_cache();
    let cache = layout_cache.lock();
    scroll_reveal_target_impl(&state.js_nodes, &state.resolved_by_id, &cache, focus_id)
}

fn scroll_walk(
    id:        u32,
    nodes:     &glyx_runtime::IdMap<u32, JsNode>,
    resolved:  &glyx_runtime::IdMap<NodeId, ResolvedLayout>,
    scroll_x:  f64,
    scroll_y:  f64,
    clip_rect: ClipRect,
    cache:     &mut glyx_runtime::IdMap<u32, [f32; 4]>,
) {
    let Some(node)      = nodes.get(&id)          else { return };
    let Some(layout_id) = node.layout_id          else { return };
    let Some(rl)        = resolved.get(&layout_id).copied() else { return };

    // Hidden nodes are invisible to both rendering and hit-testing.
    // Mark them off-screen and skip layout-cache updates for their subtree
    // (children are also hidden).
    if node.props.hidden.unwrap_or(false) {
        cache.insert(id, [-9999.0, -9999.0, 0.0, 0.0]);
        cache.remove(&(id | UNCLIPPED_KEY));
        let child_ids: SmallVec<[u32; 4]> = node.children.iter().copied().collect();
        for child_id in child_ids {
            scroll_walk(child_id, nodes, resolved, scroll_x, scroll_y, clip_rect, cache);
        }
        return;
    }

    let visible_x = (rl.x as f64 - scroll_x) as f32;
    let visible_y = (rl.y as f64 - scroll_y) as f32;
    let unclipped = [visible_x, visible_y, rl.width, rl.height];

    // If this node is inside a clipping ancestor, check whether it is at least
    // partially within the clip bounds.  A node that is fully outside the clip
    // window is invisible — write impossible coords so hit-testing misses it.
    if let Some([cx, cy, cw, ch]) = clip_rect {
        let node_bottom = visible_y + rl.height;
        let node_right  = visible_x + rl.width;
        if node_bottom <= cy || visible_y >= cy + ch
            || node_right <= cx || visible_x >= cx + cw
        {
            cache.insert(id, [-9999.0, -9999.0, 0.0, 0.0]);
            cache.insert(id | UNCLIPPED_KEY, unclipped);
            // Still recurse so children that might themselves be clipped containers
            // also get their cache entries invalidated.
            let child_ids: SmallVec<[u32; 4]> = node.children.iter().copied().collect();
            for child_id in child_ids {
                scroll_walk(child_id, nodes, resolved, scroll_x, scroll_y, clip_rect, cache);
            }
            return;
        }
    }

    // Store the rect INTERSECTED with the clip ancestor: a node half-scrolled
    // out of a ScrollView must only be hit-testable where it is actually
    // visible — otherwise scrolled content invisibly covers fixed chrome
    // (headers, tab bars) and steals its clicks.
    let clipped = if let Some([cx, cy, cw, ch]) = clip_rect {
        let ix = visible_x.max(cx);
        let iy = visible_y.max(cy);
        let iw = (visible_x + rl.width).min(cx + cw) - ix;
        let ih = (visible_y + rl.height).min(cy + ch) - iy;
        [ix, iy, iw.max(0.0), ih.max(0.0)]
    } else {
        unclipped
    };
    cache.insert(id, clipped);
    // The un-intersected rect, only when clipping actually changed it (most
    // nodes: never) — see `UNCLIPPED_KEY`. Removed otherwise so an entry from
    // an earlier, scrolled frame can't outlive the clipping that produced it.
    if clipped != unclipped {
        cache.insert(id | UNCLIPPED_KEY, unclipped);
    } else {
        cache.remove(&(id | UNCLIPPED_KEY));
    }

    let overflows = matches!(node.props.overflow.as_deref(), Some("hidden" | "scroll"));
    let is_clip = node.props.clip.unwrap_or(false) || overflows;

    // Horizontal scrolling is opt-in (see `render_subtree`): only a node carrying `scroll_offset_x` has a
    // content width and shifts its children sideways.
    let own_x = node.props.scroll_offset_x;
    let max_child_right: f64 = if is_clip && own_x.is_some() {
        node.children.iter()
            .filter_map(|&cid| {
                let cn   = nodes.get(&cid)?;
                let clid = cn.layout_id?;
                resolved.get(&clid).copied().map(|crl| (crl.x + crl.width) as f64)
            })
            .fold(f64::NEG_INFINITY, f64::max)
    } else {
        f64::NEG_INFINITY
    };
    let mut content_w = 0.0f32;
    let child_scroll_x = match own_x {
        None => scroll_x,
        Some(ox) if is_clip && max_child_right.is_finite() => {
            let pad = match node.props.padding { Some(LengthValue::Px(px)) => px as f64, _ => 0.0 };
            content_w = (max_child_right + pad - rl.x as f64).max(0.0) as f32;
            let max_s = (max_child_right + pad - (rl.x as f64 + rl.width as f64)).max(0.0);
            scroll_x + (ox as f64).min(max_s).max(0.0)
        }
        Some(ox) if is_clip => scroll_x + (ox as f64).max(0.0),
        Some(ox) => scroll_x + ox as f64,
    };

    let child_scroll_y = {
        let raw = scroll_y + node.props.scroll_offset_y.unwrap_or(0.0) as f64;
        if is_clip {
            let rh = rl.height as f64;
            let max_child_bottom = node.children.iter()
                .filter_map(|&cid| {
                    let cn   = nodes.get(&cid)?;
                    let clid = cn.layout_id?;
                    resolved.get(&clid).copied()
                        .map(|crl| (crl.y + crl.height) as f64)
                })
                .fold(f64::NEG_INFINITY, f64::max);

            if max_child_bottom.is_finite() {
                let pad   = match node.props.padding { Some(LengthValue::Px(px)) => px as f64, _ => 0.0 };
                // Publish the measured content height under the high-bit key so
                // __glyx_getLayout can report it as `contentHeight` — JS ScrollView
                // uses it to clamp wheel/scrollbar scrolling to real content.
                let content_h = (max_child_bottom + pad - rl.y as f64).max(0.0) as f32;
                cache.insert(id | CONTENT_HEIGHT_KEY, [0.0, 0.0, content_w, content_h]);
                let max_s = (max_child_bottom + pad - (rl.y as f64 + rh)).max(0.0);
                raw.min(max_s).max(0.0)
            } else {
                raw.max(0.0)
            }
        } else {
            raw
        }
    };

    // If this node is a clip container, its screen-space rect becomes the active
    // clip rect for all descendants.  Use visible_y (not rl.y) because an outer
    // scroll may already have shifted this container on screen.
    let child_clip = if is_clip {
        Some([visible_x, visible_y, rl.width, rl.height])
    } else {
        clip_rect
    };

    let child_ids: SmallVec<[u32; 4]> = node.children.iter().copied().collect();
    for child_id in child_ids {
        scroll_walk(child_id, nodes, resolved, child_scroll_x, child_scroll_y, child_clip, cache);
    }
}

// ── CSS Grid string-parsing helpers ─────────────────────────────────────

/// Tokenize a grid template string, respecting `repeat(...)` as a single token.
fn tokenize_template(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' => { depth += 1; current.push(c); }
            ')' => { depth -= 1; current.push(c); }
            c if c.is_whitespace() && depth == 0 => {
                if !current.is_empty() {
                    tokens.push(current.clone());
                    current.clear();
                }
            }
            c => { current.push(c); }
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Parse a single non-repeated track value (`"1fr"`, `"100px"`, `"50%"`, etc.)
fn parse_non_repeated_track(s: &str) -> Option<TrackSizingFunction> {
    let s = s.trim();
    if let Some(n) = s.strip_suffix("fr") {
        let flex: f32 = n.trim().parse().ok()?;
        return Some(MinMax {
            min: MinTrackSizingFunction::AUTO,
            max: MaxTrackSizingFunction::from_fr(flex),
        });
    }
    if let Some(n) = s.strip_suffix("px") {
        let v: f32 = n.trim().parse().ok()?;
        return Some(MinMax { min: MinTrackSizingFunction::length(v), max: MaxTrackSizingFunction::length(v) });
    }
    if let Some(p) = s.strip_suffix('%') {
        let v: f32 = p.trim().parse().ok()?;
        return Some(MinMax { min: MinTrackSizingFunction::percent(v / 100.0), max: MaxTrackSizingFunction::percent(v / 100.0) });
    }
    match s {
        "min-content" => Some(MinMax { min: MinTrackSizingFunction::MIN_CONTENT, max: MaxTrackSizingFunction::MIN_CONTENT }),
        "max-content" => Some(MinMax { min: MinTrackSizingFunction::MAX_CONTENT, max: MaxTrackSizingFunction::MAX_CONTENT }),
        "auto" => Some(MinMax { min: MinTrackSizingFunction::AUTO, max: MaxTrackSizingFunction::AUTO }),
        _ => None,
    }
}

/// Parse a `minmax(a, b)` expression.
fn parse_minmax(s: &str) -> Option<TrackSizingFunction> {
    let inner = s.strip_prefix("minmax(")?.strip_suffix(')')?;
    let (a, b) = inner.split_once(',')?;
    let min = parse_min_track(a.trim());
    let max = parse_max_track(b.trim());
    match (min, max) {
        (Some(min), Some(max)) => Some(MinMax { min, max }),
        _ => None,
    }
}

fn parse_min_track(s: &str) -> Option<MinTrackSizingFunction> {
    let s = s.trim();
    if let Some(n) = s.strip_suffix("px") {
        let v: f32 = n.parse().ok()?;
        return Some(MinTrackSizingFunction::length(v));
    }
    if let Some(p) = s.strip_suffix('%') {
        let v: f32 = p.parse().ok()?;
        return Some(MinTrackSizingFunction::percent(v / 100.0));
    }
    match s {
        "min-content" => Some(MinTrackSizingFunction::MIN_CONTENT),
        "max-content" => Some(MinTrackSizingFunction::MAX_CONTENT),
        "auto" => Some(MinTrackSizingFunction::AUTO),
        _ => None,
    }
}

fn parse_max_track(s: &str) -> Option<MaxTrackSizingFunction> {
    let s = s.trim();
    if let Some(n) = s.strip_suffix("fr") {
        let flex: f32 = n.parse().ok()?;
        return Some(MaxTrackSizingFunction::from_fr(flex));
    }
    if let Some(n) = s.strip_suffix("px") {
        let v: f32 = n.parse().ok()?;
        return Some(MaxTrackSizingFunction::length(v));
    }
    if let Some(p) = s.strip_suffix('%') {
        let v: f32 = p.parse().ok()?;
        return Some(MaxTrackSizingFunction::percent(v / 100.0));
    }
    match s {
        "min-content" => Some(MaxTrackSizingFunction::MIN_CONTENT),
        "max-content" => Some(MaxTrackSizingFunction::MAX_CONTENT),
        "auto" => Some(MaxTrackSizingFunction::AUTO),
        _ => None,
    }
}

/// Parse a `repeat(N, ...)` expression.
fn parse_repeat(s: &str) -> Option<GridTemplateComponent<String>> {
    let inner = s.strip_prefix("repeat(")?.strip_suffix(')')?;
    let (count_str, rest) = inner.split_once(',')?;
    let count_str = count_str.trim();
    let count = match count_str {
        "auto-fill" => RepetitionCount::AutoFill,
        "auto-fit"  => RepetitionCount::AutoFit,
        _           => RepetitionCount::Count(count_str.parse().ok()?),
    };
    let mut tracks = Vec::new();
    for tok in tokenize_template(rest) {
        if let Some(t) = parse_non_repeated_track(&tok) {
            tracks.push(t);
        }
    }
    if tracks.is_empty() { return None; }
    Some(GridTemplateComponent::Repeat(GridTemplateRepetition { count, tracks, line_names: vec![] }))
}

/// Parse a `gridTemplateColumns` or `gridTemplateRows` string into `Vec<GridTemplateComponent>`.
fn parse_grid_template_string(s: &str) -> Option<Vec<GridTemplateComponent<String>>> {
    let mut result = Vec::new();
    for token in tokenize_template(s) {
        if token.starts_with("repeat(") {
            if let Some(t) = parse_repeat(&token) {
                result.push(t);
            }
        } else if token.starts_with("minmax(") {
            if let Some(t) = parse_minmax(&token) {
                result.push(GridTemplateComponent::Single(t));
            }
        } else if let Some(t) = parse_non_repeated_track(&token) {
            result.push(GridTemplateComponent::Single(t));
        }
    }
    if result.is_empty() { None } else { Some(result) }
}

/// Parse a `gridColumn` or `gridRow` string like `"1 / -1"`, `"span 2"`, `"auto"` into `Line<GridPlacement>`.
fn parse_grid_placement_line(s: &str) -> Line<GridPlacement> {
    let s = s.trim();
    if let Some((start, end)) = s.split_once('/') {
        Line {
            start: parse_single_placement(start.trim()),
            end: parse_single_placement(end.trim()),
        }
    } else {
        let p = parse_single_placement(s);
        Line { start: p, end: GridPlacement::Auto }
    }
}

fn parse_single_placement(s: &str) -> GridPlacement {
    let s = s.trim();
    if s == "auto" { return GridPlacement::Auto; }
    if let Some(n) = s.strip_prefix("span ") {
        if let Ok(span) = n.trim().parse::<u16>() {
            return GridPlacement::Span(span);
        }
    }
    // Try as a raw line index (positive or negative).
    if let Ok(n) = s.parse::<i16>() {
        return GridPlacement::from_line_index(n);
    }
    GridPlacement::Auto
}

#[cfg(test)]
mod scroll_reveal_tests {
    use super::*;

    /// A small scene: a column holding `count` fixed-height rows, each a row of two boxes.
    fn row_scene(rows: &[u32]) -> glyx_runtime::IdMap<u32, JsNode> {
        use glyx_runtime::bindings::{LengthValue, NodeProps};
        let boxed = |w: f32, h: f32| NodeProps { width: Some(LengthValue::Px(w)), height: Some(LengthValue::Px(h)), ..NodeProps::default() };
        let mut nodes = glyx_runtime::IdMap::default();
        let mut list = JsNode::new(NodeType::View, NodeProps { flex_direction: Some("column".into()), ..boxed(300.0, 1000.0) });
        for &r in rows {
            let (row_id, a, b) = (100 + r * 3, 101 + r * 3, 102 + r * 3);
            let mut row = JsNode::new(NodeType::View, NodeProps { flex_direction: Some("row".into()), ..boxed(300.0, 20.0 + (r % 3) as f32) });
            row.parent = Some(1);
            for (id, w) in [(a, 40.0 + r as f32), (b, 60.0)] {
                let mut n = JsNode::new(NodeType::View, boxed(w, 10.0));
                n.parent = Some(row_id);
                nodes.insert(id, n);
                row.children.push(id);
            }
            list.children.push(row_id);
            nodes.insert(row_id, row);
        }
        nodes.insert(1, list);
        nodes
    }

    /// Every node's place after a layout of the scene, keyed by JS id.
    fn placed(layout: &mut LayoutTree, nodes: &glyx_runtime::IdMap<u32, JsNode>) -> Vec<(u32, [f32; 4])> {
        let mut resolved = Vec::new();
        layout.compute_with_measure(400.0, 1200.0, &mut resolved, |_, _, _, _, _| taffy::prelude::Size::ZERO).unwrap();
        let by_layout: std::collections::HashMap<_, _> = resolved.into_iter().collect();
        let mut out: Vec<(u32, [f32; 4])> = nodes.iter()
            .filter_map(|(&id, n)| by_layout.get(&n.layout_id?).map(|r| (id, [r.x, r.y, r.width, r.height])))
            .collect();
        out.sort_by_key(|(id, _)| *id);
        out
    }

    #[test]
    fn syncing_the_layout_tree_gives_the_places_a_full_rebuild_gives() {
        // A window of rows that advances: rows leave at the top, new ones arrive at the bottom, one is swapped for another.
        let mut layout = LayoutTree::new();
        let mut nodes = row_scene(&[0, 1, 2, 3, 4, 5]);
        rebuild_layout_from_scene(&mut layout, &mut nodes, 1);
        let before = placed(&mut layout, &nodes);
        assert!(!before.is_empty());
        let mut removed = Vec::new();

        for step in 1..8u32 {
            // Drop the first row (and its boxes), add one at the end, as a scroll of one row does.
            let first = nodes.get(&1).unwrap().children[0];
            let gone: Vec<u32> = std::iter::once(first).chain(nodes.get(&first).unwrap().children.iter().copied()).collect();
            for g in gone {
                if let Some(lid) = nodes.get(&g).and_then(|n| n.layout_id) { removed.push(lid); }
                nodes.remove(&g);
            }
            nodes.get_mut(&1).unwrap().children.retain(|c| *c != first);
            let fresh = row_scene(&[5 + step]);
            for (id, mut n) in fresh {
                if id == 1 { continue; }
                if n.parent == Some(1) { nodes.get_mut(&1).unwrap().children.push(id); }
                n.layout_id = None;
                nodes.insert(id, n);
            }
            assert!(sync_layout_structure(&mut layout, &mut nodes, 1, &mut removed), "step {step} fell back");
            let synced = placed(&mut layout, &nodes);

            // The same scene laid out from scratch.
            let mut fresh_layout = LayoutTree::new();
            let mut copy: glyx_runtime::IdMap<u32, JsNode> = nodes.iter().map(|(&id, n)| {
                let mut c = JsNode::new(n.node_type.clone(), n.props.clone());
                c.parent = n.parent;
                c.children = n.children.clone();
                (id, c)
            }).collect();
            rebuild_layout_from_scene(&mut fresh_layout, &mut copy, 1);
            assert_eq!(synced, placed(&mut fresh_layout, &copy), "step {step}");
        }
        // Nothing piled up: the tree holds about what the scene does.
        assert!(layout.node_count() <= nodes.len() + 2, "{} layout nodes for {} scene nodes", layout.node_count(), nodes.len());
    }

    #[test]
    fn syncing_declines_when_there_is_no_layout_yet() {
        let mut layout = LayoutTree::new();
        let mut nodes = row_scene(&[0]);
        assert!(!sync_layout_structure(&mut layout, &mut nodes, 1, &mut Vec::new()));
    }

    fn node_with_layout(parent: Option<u32>, children: &[u32], layout_id: u64) -> JsNode {
        let mut n = JsNode::new(NodeType::View, NodeProps::default());
        n.parent = parent;
        n.children = children.iter().copied().collect();
        n.layout_id = Some(NodeId::from(layout_id));
        n
    }

    fn node_without_layout(parent: Option<u32>, children: &[u32]) -> JsNode {
        let mut n = JsNode::new(NodeType::View, NodeProps::default());
        n.parent = parent;
        n.children = children.iter().copied().collect();
        n
    }

    fn scroll_container(parent: Option<u32>, children: &[u32], offset: f32, layout_id: u64) -> JsNode {
        let mut n = JsNode::new(
            NodeType::View,
            NodeProps { clip: Some(true), scroll_offset_y: Some(offset), ..NodeProps::default() },
        );
        n.parent = parent;
        n.children = children.iter().copied().collect();
        n.layout_id = Some(NodeId::from(layout_id));
        n
    }

    fn rl(y: f32, height: f32) -> ResolvedLayout {
        ResolvedLayout { x: 0.0, y, width: 400.0, height }
    }

    // Tree: 0 (root) -> 1 (scroll container, RAW y=0, height=300)
    //         -> 2,3,4,5,6,7 (rows, RAW y=0,100,200,300,400,500, height 100 each)
    // Content height = 600 (last row bottom - container top), matching a
    // container that's exactly 2 rows taller than its own viewport.
    fn sample(offset: f32) -> (
        glyx_runtime::IdMap<u32, JsNode>,
        glyx_runtime::IdMap<NodeId, ResolvedLayout>,
        glyx_runtime::IdMap<u32, [f32; 4]>,
    ) {
        let mut nodes = glyx_runtime::IdMap::default();
        nodes.insert(0, node_with_layout(None, &[1], 0));
        nodes.insert(1, scroll_container(Some(0), &[2, 3, 4, 5, 6, 7], offset, 1));
        for row_id in 2..=7u32 {
            nodes.insert(row_id, node_with_layout(Some(1), &[], row_id as u64));
        }

        let mut resolved = glyx_runtime::IdMap::default();
        resolved.insert(NodeId::from(0u64), rl(0.0, 900.0)); // root, irrelevant size
        resolved.insert(NodeId::from(1u64), rl(0.0, 300.0)); // container: RAW y=0, height=300
        for (i, row_id) in (2..=7u32).enumerate() {
            resolved.insert(NodeId::from(row_id as u64), rl(i as f32 * 100.0, 100.0));
        }

        let mut cache = glyx_runtime::IdMap::default();
        cache.insert(1 | CONTENT_HEIGHT_KEY, [0.0, 0.0, 0.0, 600.0]);
        (nodes, resolved, cache)
    }

    #[test]
    fn scroll_walk_publishes_the_unclipped_rect_only_while_clipping_changes_it() {
        // 1 = clip container at (0,0) 100x100; 2 = child straddling its bottom
        // edge (y 50..150); 3 = child fully inside.
        let mut nodes = glyx_runtime::IdMap::default();
        let mut container = node_with_layout(None, &[2, 3], 1);
        container.props.clip = Some(true);
        nodes.insert(1, container);
        nodes.insert(2, node_with_layout(Some(1), &[], 2));
        nodes.insert(3, node_with_layout(Some(1), &[], 3));
        let mut resolved = glyx_runtime::IdMap::default();
        resolved.insert(NodeId::from(1u64), ResolvedLayout { x: 0.0, y: 0.0, width: 100.0, height: 100.0 });
        resolved.insert(NodeId::from(2u64), ResolvedLayout { x: 0.0, y: 50.0, width: 100.0, height: 100.0 });
        resolved.insert(NodeId::from(3u64), ResolvedLayout { x: 0.0, y: 0.0, width: 100.0, height: 20.0 });

        let mut cache = glyx_runtime::IdMap::default();
        scroll_walk(1, &nodes, &resolved, 0.0, 0.0, None, &mut cache);
        assert_eq!(cache[&2], [0.0, 50.0, 100.0, 50.0], "plain entry is the visible part");
        assert_eq!(cache[&(2 | UNCLIPPED_KEY)], [0.0, 50.0, 100.0, 100.0], "full box published");
        assert!(!cache.contains_key(&(3 | UNCLIPPED_KEY)), "unclipped node needs no extra entry");

        // Child 2 moves fully inside: its stale unclipped entry must go.
        resolved.insert(NodeId::from(2u64), ResolvedLayout { x: 0.0, y: 20.0, width: 100.0, height: 30.0 });
        scroll_walk(1, &nodes, &resolved, 0.0, 0.0, None, &mut cache);
        assert!(!cache.contains_key(&(2 | UNCLIPPED_KEY)));
    }

    #[test]
    fn scroll_walk_shifts_a_sideways_scroller_and_publishes_its_content_width() {
        // 1 = clip container 100x100 that scrolls sideways (offset 60); 2 = child at x 0..300;
        // 3 = child at x 120..220, outside the viewport until scrolled.
        let mut nodes = glyx_runtime::IdMap::default();
        let mut container = node_with_layout(None, &[2, 3], 1);
        container.props.clip = Some(true);
        container.props.scroll_offset_x = Some(60.0);
        nodes.insert(1, container);
        nodes.insert(2, node_with_layout(Some(1), &[], 2));
        nodes.insert(3, node_with_layout(Some(1), &[], 3));
        let mut resolved = glyx_runtime::IdMap::default();
        resolved.insert(NodeId::from(1u64), ResolvedLayout { x: 0.0, y: 0.0, width: 100.0, height: 100.0 });
        resolved.insert(NodeId::from(2u64), ResolvedLayout { x: 0.0, y: 0.0, width: 300.0, height: 20.0 });
        resolved.insert(NodeId::from(3u64), ResolvedLayout { x: 120.0, y: 30.0, width: 100.0, height: 20.0 });

        let mut cache = glyx_runtime::IdMap::default();
        scroll_walk(1, &nodes, &resolved, 0.0, 0.0, None, &mut cache);
        assert_eq!(cache[&(1 | CONTENT_HEIGHT_KEY)][2], 300.0, "content width published");
        assert_eq!(cache[&2], [0.0, 0.0, 100.0, 20.0], "the wide child is clipped to the viewport");
        assert_eq!(cache[&3], [60.0, 30.0, 40.0, 20.0], "child 3 slid in from x=120 to x=60, clipped at 100");

        // Past the end it clamps: 300 of content in 100 gives at most 200.
        nodes.get_mut(&1).unwrap().props.scroll_offset_x = Some(999.0);
        scroll_walk(1, &nodes, &resolved, 0.0, 0.0, None, &mut cache);
        assert_eq!(cache[&3], [0.0, 30.0, 20.0, 20.0], "clamped at 200: child 3 (x -80..20) keeps 20px in view, not none");

        // Without the prop, wide content never shifts and no width is published.
        nodes.get_mut(&1).unwrap().props.scroll_offset_x = None;
        scroll_walk(1, &nodes, &resolved, 0.0, 0.0, None, &mut cache);
        assert_eq!(cache[&(1 | CONTENT_HEIGHT_KEY)][2], 0.0);
        assert_eq!(cache[&3], [-9999.0, -9999.0, 0.0, 0.0], "child 3 starts beyond the viewport edge");
    }

    /// A sideways scroller (id 1, 100 wide, offset `offset`) holding a vertical list (id 2, clip, no x offset)
    /// whose rows (ids 3..) are 100 wide each, side by side; row 4 sits at x 150..250.
    fn x_sample(offset: f32) -> (glyx_runtime::IdMap<u32, JsNode>, glyx_runtime::IdMap<NodeId, ResolvedLayout>, glyx_runtime::IdMap<u32, [f32; 4]>) {
        let mut nodes = glyx_runtime::IdMap::default();
        let mut pane = node_with_layout(None, &[2], 1);
        pane.props.clip = Some(true);
        pane.props.scroll_offset_x = Some(offset);
        nodes.insert(1, pane);
        let mut list = node_with_layout(Some(1), &[3, 4], 2);
        list.props.clip = Some(true);
        nodes.insert(2, list);
        nodes.insert(3, node_with_layout(Some(2), &[], 3));
        nodes.insert(4, node_with_layout(Some(2), &[], 4));
        let mut resolved = glyx_runtime::IdMap::default();
        resolved.insert(NodeId::from(1u64), ResolvedLayout { x: 0.0, y: 0.0, width: 100.0, height: 100.0 });
        resolved.insert(NodeId::from(2u64), ResolvedLayout { x: 0.0, y: 0.0, width: 400.0, height: 100.0 });
        resolved.insert(NodeId::from(3u64), ResolvedLayout { x: 0.0, y: 0.0, width: 100.0, height: 20.0 });
        resolved.insert(NodeId::from(4u64), ResolvedLayout { x: 150.0, y: 0.0, width: 100.0, height: 20.0 });
        let mut cache = glyx_runtime::IdMap::default();
        cache.insert(1 | CONTENT_HEIGHT_KEY, [0.0, 0.0, 400.0, 100.0]);
        (nodes, resolved, cache)
    }

    #[test]
    fn a_node_beyond_the_right_edge_reveals_on_the_sideways_scroller_not_the_list() {
        let (nodes, resolved, cache) = x_sample(0.0);
        // The list (id 2) is the nearest clip container, but only the pane (id 1) scrolls sideways.
        assert_eq!(nearest_scroll_container(&nodes, 4), Some(2));
        assert_eq!(nearest_x_scroll_container(&nodes, 4), Some(1));
        // Row 4 spans x 150..250 in a 100 wide viewport: scroll so its right edge lands 8px inside.
        assert_eq!(scroll_reveal_target_x_impl(&nodes, &resolved, &cache, 4), Some((1, 158.0)));
    }

    #[test]
    fn a_node_left_of_the_viewport_and_one_already_visible() {
        let (nodes, resolved, cache) = x_sample(200.0);
        // Scrolled to 200: row 3 (x 0..100) is off to the left; its left edge goes 8px inside.
        assert_eq!(scroll_reveal_target_x_impl(&nodes, &resolved, &cache, 3), Some((1, 0.0)));
        let (nodes, resolved, cache) = x_sample(150.0);
        // Scrolled to 150: row 4 (x 150..250) fills the viewport exactly, so nothing moves.
        assert_eq!(scroll_reveal_target_x_impl(&nodes, &resolved, &cache, 4), None);
        // Nothing scrolls sideways above the root.
        assert_eq!(scroll_reveal_target_x_impl(&nodes, &resolved, &cache, 1), None);
    }

    #[test]
    fn nearest_scroll_container_finds_the_immediate_clip_ancestor() {
        let (nodes, ..) = sample(0.0);
        assert_eq!(nearest_scroll_container(&nodes, 4), Some(1));
    }

    #[test]
    fn nearest_scroll_container_returns_none_outside_any_scrollable_ancestor() {
        let (nodes, ..) = sample(0.0);
        assert_eq!(nearest_scroll_container(&nodes, 0), None);
    }

    #[test]
    fn already_visible_node_needs_no_scroll() {
        // Row id=4 (raw y=200..300) is fully inside the offset-0 viewport [0,300].
        let (nodes, resolved, cache) = sample(0.0);
        assert_eq!(scroll_reveal_target_impl(&nodes, &resolved, &cache, 4), None);
    }

    #[test]
    fn fully_below_fold_node_at_offset_zero_still_reveals() {
        // THE regression this fix targets: with the old clip-cache-based
        // implementation, a node fully outside the viewport read as the
        // off-screen sentinel rect and this returned None unconditionally.
        // Row id=6 (raw y=400..500) is entirely below the offset-0 viewport
        // [0,300] — a real Tab press reaching a deep list item on the first
        // press, not a partial/edge case.
        let (nodes, resolved, cache) = sample(0.0);
        let (scroll_id, new_offset) = scroll_reveal_target_impl(&nodes, &resolved, &cache, 6).unwrap();
        assert_eq!(scroll_id, 1);
        // content_bottom(500) + margin(8) - container_height(300) = 208.
        assert_eq!(new_offset, 208.0);
    }

    #[test]
    fn below_fold_node_scrolls_down_with_reveal_margin() {
        // Row id=4 (raw y=200..300) sits exactly flush with the viewport
        // bottom at offset 0 — content_bottom(300) > viewport_bottom(300) is
        // false, so this should NOT trigger (flush isn't "below"); row id=5
        // (raw y=300..400) is genuinely below by 100px.
        let (nodes, resolved, cache) = sample(0.0);
        assert_eq!(scroll_reveal_target_impl(&nodes, &resolved, &cache, 4), None);
        let (scroll_id, new_offset) = scroll_reveal_target_impl(&nodes, &resolved, &cache, 5).unwrap();
        assert_eq!(scroll_id, 1);
        // content_bottom(400) + margin(8) - container_height(300) = 108.
        assert_eq!(new_offset, 108.0);
    }

    #[test]
    fn above_fold_node_scrolls_up_with_reveal_margin() {
        // Container scrolled to 350 (viewport [350,650]); row id=3 (raw
        // y=100..200) sits entirely above it.
        let (nodes, resolved, cache) = sample(350.0);
        let (scroll_id, new_offset) = scroll_reveal_target_impl(&nodes, &resolved, &cache, 3).unwrap();
        assert_eq!(scroll_id, 1);
        // content_top(100) - margin(8) = 92.
        assert_eq!(new_offset, 92.0);
    }

    #[test]
    fn reveal_clamps_at_zero_even_if_the_raw_target_would_go_negative() {
        // Row id=2 (raw y=0..100) is the very first row — revealing it with
        // the margin subtracted would go negative; must clamp to 0.
        let (nodes, resolved, cache) = sample(50.0);
        let (_, new_offset) = scroll_reveal_target_impl(&nodes, &resolved, &cache, 2).unwrap();
        assert_eq!(new_offset, 0.0);
    }

    #[test]
    fn reveal_clamps_at_max_scroll_even_if_the_raw_target_would_overshoot() {
        // max_scroll = content_h(600) - container_height(300) = 300. Row
        // id=7 (raw y=500..600, the very last row) would compute a target
        // past that; must clamp to 300, not overshoot.
        let (nodes, resolved, cache) = sample(0.0);
        let (_, new_offset) = scroll_reveal_target_impl(&nodes, &resolved, &cache, 7).unwrap();
        assert_eq!(new_offset, 300.0);
    }

    #[test]
    fn re_tabbing_to_an_already_revealed_node_is_a_no_op() {
        // Row id=6 needed offset 208 (see the regression test above). Once
        // the container is actually AT 208, re-focusing the same row must
        // not fire again (it's fully visible at that offset) — this is what
        // makes repeated Tab presses settle instead of drifting.
        let (nodes, resolved, cache) = sample(208.0);
        assert_eq!(scroll_reveal_target_impl(&nodes, &resolved, &cache, 6), None);
    }

    #[test]
    fn no_op_when_focus_id_has_no_layout_yet() {
        let (mut nodes, resolved, cache) = sample(0.0);
        nodes.insert(99, node_without_layout(Some(1), &[]));
        assert_eq!(scroll_reveal_target_impl(&nodes, &resolved, &cache, 99), None);
    }

    #[test]
    fn no_op_when_focus_id_is_not_inside_any_scrollable_ancestor() {
        let (nodes, resolved, cache) = sample(0.0);
        assert_eq!(scroll_reveal_target_impl(&nodes, &resolved, &cache, 0), None);
    }

    #[test]
    fn no_op_when_focus_id_does_not_exist() {
        let (nodes, resolved, cache) = sample(0.0);
        assert_eq!(scroll_reveal_target_impl(&nodes, &resolved, &cache, 999), None);
    }
}

/// A Text's measured size after its line limit (`numberOfLines`).
///
/// Height is capped at the limit. Width is capped at the width offered: an
/// unbreakable word would otherwise report its full width, push past its
/// container and get clipped instead of cut with "…" (as in CSS, where
/// `text-overflow` text has no min-content floor). Unlimited text keeps its
/// natural width.
fn limited_text_size(tw: f32, th: f32, max_w: f32, max_height: Option<f32>) -> (f32, f32) {
    match max_height {
        Some(max_h) => (tw.min(max_w), th.min(max_h)),
        None => (tw, th),
    }
}

#[cfg(test)]
mod limited_text_tests {
    use super::limited_text_size;

    #[test]
    fn line_limited_text_never_reports_more_width_than_offered() {
        // "IMG_20240613_103915_888~3.jpg": one unbreakable word, 220px, in 150px.
        assert_eq!(limited_text_size(220.0, 18.0, 150.0, Some(19.6)), (150.0, 18.0));
        // Min-content probe: a truncating text can shrink to nothing.
        assert_eq!(limited_text_size(220.0, 18.0, 0.0, Some(19.6)), (0.0, 18.0));
        // Height is capped at the line limit.
        assert_eq!(limited_text_size(100.0, 60.0, 150.0, Some(19.6)), (100.0, 19.6));
        // Without a limit, text keeps its natural (overflowing) size.
        assert_eq!(limited_text_size(220.0, 18.0, 150.0, None), (220.0, 18.0));
    }
}

#[cfg(test)]
mod text_remeasure_tests {
    use super::layout_props_changed;
    use glyx_runtime::bindings::NodeProps;

    #[test]
    fn restyling_text_in_place_remeasures_it() {
        // Rich-text bolds a span by updating the existing Text node. Its
        // width changes, so layout must see it (the phantom gap / overlap
        // after bolding part of a word).
        let base = NodeProps { text: Some("thing".into()), ..NodeProps::default() };
        let bold = NodeProps { font_weight: Some("bold".into()), ..base.clone() };
        let italic = NodeProps { font_style: Some("italic".into()), ..base.clone() };
        let lh = NodeProps { line_height: Some(24.0), ..base.clone() };
        let single = NodeProps { text_scroll_x: Some(0.0), ..base.clone() };
        assert!(layout_props_changed(&bold, &base));
        assert!(layout_props_changed(&base, &bold));
        assert!(layout_props_changed(&italic, &base));
        assert!(layout_props_changed(&lh, &base));
        assert!(layout_props_changed(&single, &base));
        // Scrolling a single-line input isn't a size change.
        let scrolled = NodeProps { text_scroll_x: Some(40.0), ..base.clone() };
        assert!(!layout_props_changed(&scrolled, &single));
    }
}

#[cfg(test)]
mod frame_walk_tests {
    use super::*;
    use glyx_runtime::IdMap;

    /// Every prop `scroll_walk` reads must republish the hit-testing rects, and a purely visual one must not.
    #[test]
    fn only_props_the_walk_reads_make_positions_stale() {
        let base = NodeProps::default();
        let with = |f: &dyn Fn(&mut NodeProps)| { let mut p = NodeProps::default(); f(&mut p); position_props_changed(&p, &base) };
        assert!(with(&|p| p.hidden = Some(true)));
        assert!(with(&|p| p.clip = Some(true)));
        assert!(with(&|p| p.overflow = Some("scroll".into())));
        assert!(with(&|p| p.padding = Some(LengthValue::Px(4.0))));
        assert!(with(&|p| p.scroll_offset_x = Some(1.0)));
        assert!(with(&|p| p.scroll_offset_y = Some(1.0)));
        assert!(!with(&|p| p.opacity = Some(0.5)));
        assert!(!with(&|p| p.text = Some("hi".into())));
    }

    /// What one publish of the hit-testing rects costs, and what a node weighs:
    /// `cargo test --release -p glyx-core --no-default-features --features quickjs --lib frame_walk_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement, not a check"]
    fn frame_walk_cost() {
        println!("JsNode: {} bytes (NodeProps {})", std::mem::size_of::<JsNode>(), std::mem::size_of::<NodeProps>());
        for rows in [250u32, 2500] {
            let mut tree: TaffyTree<()> = TaffyTree::new();
            let mut nodes: IdMap<u32, JsNode> = IdMap::default();
            let mut resolved: IdMap<NodeId, ResolvedLayout> = IdMap::default();
            let mut add = |id: u32, y: f32, children: Vec<u32>| {
                let mut node = JsNode::new(NodeType::View, NodeProps::default());
                let lid = tree.new_leaf(Style::default()).unwrap();
                node.layout_id = Some(lid);
                node.children = children.into_iter().collect();
                nodes.insert(id, node);
                resolved.insert(lid, ResolvedLayout { x: 0.0, y, width: 100.0, height: 20.0 });
            };
            for r in 0..rows {
                let row = 2 + r * 4;
                for k in 1..4 { add(row + k, r as f32 * 20.0, vec![]); }
                add(row, r as f32 * 20.0, vec![row + 1, row + 2, row + 3]);
            }
            add(1, 0.0, (0..rows).map(|r| 2 + r * 4).collect());
            let mut cache = IdMap::default();
            let mut ms: Vec<f64> = (0..60).map(|_| {
                let t = std::time::Instant::now();
                scroll_walk(1, &nodes, &resolved, 0.0, 0.0, None, &mut cache);
                t.elapsed().as_secs_f64() * 1000.0
            }).collect();
            ms.sort_by(f64::total_cmp);
            println!("{} nodes: {:.3} ms per walk", nodes.len(), ms[30]);
        }
    }
}
