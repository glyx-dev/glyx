use super::*;
pub fn get_time(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    _args:  v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        // Fractional ms: the `performance.now()` polyfill is built on this,
        // and React's render timings need sub-millisecond resolution.
        .as_secs_f64() * 1000.0;
    rv.set(v8::Number::new(scope, ms).into());
}

/// `__glyx_request_frame(ms)` — schedule a redraw after `ms` milliseconds.
///
/// Called by the `setTimeout` polyfill so timer-driven animation loops
/// (canvas, React scheduler) wake the winit event loop at the right time
/// without spinning the GPU on static screens.
pub fn request_frame_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:  v8::FunctionCallbackArguments,
    _rv:   v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let ext   = v8::Local::<v8::External>::try_from(args.data()).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };
    let ms = args.get(0)
        .number_value(scope)
        .unwrap_or(16.0)
        .max(0.0) as u64;
    if let Some(redraw) = state.request_redraw.as_ref().map(Arc::clone) {
        state.tokio.spawn(async move {
            if ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
            redraw();
        });
    }
}

/// `__glyx_devNet(json)`: one network event for the DevTools Network panel
/// (see `net_bus`). Only called when the app runs with devtools on.
pub fn js_dev_net(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:  v8::FunctionCallbackArguments,
    _rv:   v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let Some(json) = args.get(0).to_string(scope).map(|s| s.to_rust_string_lossy(scope.as_ref())) else { return };
    let ext   = v8::Local::<v8::External>::try_from(args.data()).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };
    crate::net_bus::publish(Some(state.my_handle), json);
}

pub fn js_log(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:  v8::FunctionCallbackArguments,
    _rv:   v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let msg = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope.as_ref()))
        .unwrap_or_else(|| "<no message>".into());
    log::info!("[JS] {}", msg);

    // Forward to CDP inspector console if connected.
    let ext   = v8::Local::<v8::External>::try_from(args.data()).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };
    crate::log_bus::publish(Some(state.my_handle), &msg);
    if let Some(tx) = state.cdp_log_tx.lock().as_ref() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let value_json = serde_json::to_string(&msg).unwrap_or_default();
        let cdp = format!(
            r#"{{"method":"Runtime.consoleAPICalled","params":{{"type":"log","args":[{{"type":"string","value":{value_json}}}],"timestamp":{ts},"executionContextId":1}}}}"#
        );
        let _ = tx.send(cdp);
    }
}

// __glyx_pollEvents
//
// Returns a JS Array of event objects. Each object has a `type` string
// plus type-specific fields:
//   { type: "mouseButton", x, y, button, pressed }
//   { type: "cursorMoved", x, y }
//   { type: "keyInput",    key, text, pressed }
//   { type: "scroll",      deltaY }

pub fn poll_events_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let events: Vec<InputEvent> = {
        let mut q = state.events.lock();
        q.drain(..).collect()
    };

    let array = v8::Array::new(scope, events.len() as i32);
    for (i, ev) in events.into_iter().enumerate() {
        let obj = v8::Object::new(scope);

        macro_rules! set_str {
            ($key:literal, $val:expr) => {
                let k = v8::String::new(scope, $key).unwrap();
                let v = v8::String::new(scope, $val).unwrap();
                obj.set(scope, k.into(), v.into());
            };
        }
        macro_rules! set_num {
            ($key:literal, $val:expr) => {
                let k = v8::String::new(scope, $key).unwrap();
                let v = v8::Number::new(scope, $val as f64);
                obj.set(scope, k.into(), v.into());
            };
        }
        macro_rules! set_bool {
            ($key:literal, $val:expr) => {
                let k = v8::String::new(scope, $key).unwrap();
                let v = v8::Boolean::new(scope, $val);
                obj.set(scope, k.into(), v.into());
            };
        }

        match ev {
            InputEvent::MouseButton { x, y, button, pressed, target } => {
                set_str!("type", "mouseButton");
                set_num!("x", x);
                set_num!("y", y);
                set_num!("button", button);
                set_bool!("pressed", pressed);
                let k = v8::String::new(scope, "target").unwrap();
                let v: v8::Local<v8::Value> = match target {
                    Some(id) => v8::Number::new(scope, id as f64).into(),
                    None => v8::null(scope).into(),
                };
                obj.set(scope, k.into(), v);
            }
            InputEvent::CursorMoved { x, y, target, trail } => {
                set_str!("type", "cursorMoved");
                set_num!("x", x);
                set_num!("y", y);
                if !trail.is_empty() {
                    let arr = v8::Array::new(scope, trail.len() as i32);
                    for (k, v) in trail.iter().enumerate() {
                        let n = v8::Number::new(scope, *v as f64);
                        arr.set_index(scope, k as u32, n.into());
                    }
                    let k = v8::String::new(scope, "trail").unwrap();
                    obj.set(scope, k.into(), arr.into());
                }
                let k = v8::String::new(scope, "target").unwrap();
                let v: v8::Local<v8::Value> = match target {
                    Some(id) => v8::Number::new(scope, id as f64).into(),
                    None => v8::null(scope).into(),
                };
                obj.set(scope, k.into(), v);
            }
            InputEvent::KeyInput { key, text, pressed } => {
                set_str!("type", "keyInput");
                set_str!("key", &key);
                set_bool!("pressed", pressed);
                if let Some(t) = text {
                    set_str!("text", &t);
                }
            }
            InputEvent::Scroll { delta_x, delta_y } => {
                set_str!("type", "scroll");
                set_num!("deltaX", delta_x);
                set_num!("deltaY", delta_y);
            }
            InputEvent::ScrollbarDrag { node_id, scroll_y } => {
                set_str!("type", "scrollbarDrag");
                set_num!("nodeId", node_id);
                set_num!("scrollY", scroll_y);
            }
            InputEvent::CanvasExport { req_id, data, error } => {
                set_str!("type", "canvasExport");
                set_num!("reqId", req_id);
                if !data.is_empty() { set_str!("data", &data); }
                if !error.is_empty() { set_str!("error", &error); }
            }
            InputEvent::ScrollbarDragX { node_id, scroll_x } => {
                set_str!("type", "scrollbarDragX");
                set_num!("nodeId", node_id);
                set_num!("scrollX", scroll_x);
            }
            InputEvent::ScrollIntoViewX { node_id, scroll_x } => {
                set_str!("type", "scrollIntoViewX");
                set_num!("nodeId", node_id);
                set_num!("scrollX", scroll_x);
            }
            InputEvent::ScrollIntoView { node_id, scroll_y } => {
                set_str!("type", "scrollIntoView");
                set_num!("nodeId", node_id);
                set_num!("scrollY", scroll_y);
            }
            InputEvent::Resize { width, height } => {
                set_str!("type", "resize");
                set_num!("width", width);
                set_num!("height", height);
            }
            InputEvent::ImageError { image_id, path } => {
                set_str!("type", "imageError");
                set_num!("imageId", image_id);
                set_str!("path", &path);
            }
            InputEvent::SystemWatch { id, payload } => {
                set_str!("type", "systemWatch");
                set_num!("id", id);
                set_str!("payload", &payload);
            }
            InputEvent::MenuBar { id, checked } => {
                set_str!("type", "menuBar");
                set_str!("id", &id);
                if let Some(c) = checked { set_bool!("checked", c); }
            }
            InputEvent::Tray { json } => {
                set_str!("type", "tray");
                set_str!("json", &json);
            }
            InputEvent::AccessibilityFocus { node_id } => {
                set_str!("type", "accessibilityFocus");
                set_num!("nodeId", node_id);
            }
            InputEvent::AccessibilityTextSelection { node_id, anchor, focus } => {
                set_str!("type", "accessibilityTextSelection");
                set_num!("nodeId", node_id);
                set_num!("anchor", anchor);
                set_num!("focus", focus);
            }
            InputEvent::AccessibilityValueChange { node_id, action, numeric_value } => {
                set_str!("type", "accessibilityValueChange");
                set_num!("nodeId", node_id);
                set_str!("action", &action);
                if let Some(v) = numeric_value {
                    set_num!("numericValue", v);
                }
            }
            InputEvent::Ime { kind, text, cursor_start, cursor_end } => {
                set_str!("type", "ime");
                set_str!("kind", &kind);
                if let Some(t) = text {
                    set_str!("text", &t);
                }
                if let Some(cs) = cursor_start {
                    set_num!("cursorStart", cs);
                }
                if let Some(ce) = cursor_end {
                    set_num!("cursorEnd", ce);
                }
            }
            InputEvent::DragStart { x, y } => {
                set_str!("type", "dragStart");
                set_num!("x", x);
                set_num!("y", y);
            }
            InputEvent::DragMove { x, y, dx, dy } => {
                set_str!("type", "dragMove");
                set_num!("x", x);
                set_num!("y", y);
                set_num!("dx", dx);
                set_num!("dy", dy);
            }
            InputEvent::DragEnd { x, y } => {
                set_str!("type", "dragEnd");
                set_num!("x", x);
                set_num!("y", y);
            }
        }

        array.set_index(scope, i as u32, obj.into());
    }

    rv.set(array.into());
}

// ── __glyx_getLayout ──────────────────────────────────────────────────────────
//
// Returns `{ x, y, width, height, boxX, boxY, boxWidth, boxHeight }` for the
// given node id, or `null` if the node has not been laid out yet.
//
// `x/y/width/height` are the on-screen rect INTERSECTED with the node's clip
// ancestor (what's actually visible/clickable — used for hit-testing). `box*`
// is the node's full box, scroll-adjusted but NOT clipped: measure from these
// when the math needs the node's real origin/size (text hit-testing, caret
// placement) — for a node half-scrolled out of a ScrollView the clipped `y`
// is the clip edge, not where its content starts. Identical when unclipped.
// See glyx-core layout.rs UNCLIPPED_KEY (mirrored here as a literal).
const UNCLIPPED_KEY: u32 = 0x4000_0000;

pub fn get_layout_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let id = args.get(0).number_value(scope).unwrap_or_default() as u32;
    let cache = state.layout_cache.lock();

    if let Some(&[x, y, w, h]) = cache.get(&id) {
        let obj = v8::Object::new(scope);
        macro_rules! set_num {
            ($key:literal, $val:expr) => {
                let k = v8::String::new(scope, $key).unwrap();
                let v = v8::Number::new(scope, $val as f64);
                obj.set(scope, k.into(), v.into());
            };
        }
        set_num!("x",      x);
        set_num!("y",      y);
        set_num!("width",  w);
        set_num!("height", h);
        let [bx, by, bw, bh] = cache.get(&(id | UNCLIPPED_KEY)).copied().unwrap_or([x, y, w, h]);
        set_num!("boxX",      bx);
        set_num!("boxY",      by);
        set_num!("boxWidth",  bw);
        set_num!("boxHeight", bh);
        // Clip (scroll) nodes publish measured content height under the
        // high-bit key (see glyx-core layout.rs CONTENT_HEIGHT_KEY), and the
        // content width too when they scroll sideways (0 otherwise).
        if let Some(&[_, _, cw, ch]) = cache.get(&(id | 0x8000_0000)) {
            set_num!("contentHeight", ch);
            if cw > 0.0 {
                set_num!("contentWidth", cw);
            }
        }
        rv.set(obj.into());
    } else {
        rv.set(v8::null(scope).into());
    }
}

/// The optional font argument at `index` as a `glyx_text::font_id`: a `fontFamily` string, or an object with `family`, `variations`
/// (`fontVariationSettings`) and `features` (`fontFeatureSettings`); `0` (the default font) when it is absent or asks for nothing.
fn family_arg(scope: &mut v8::ContextScope<'_, '_, v8::HandleScope<'_>>, args: &v8::FunctionCallbackArguments, index: i32) -> glyx_text::FamilyId {
    let v = args.get(index);
    if v.is_string() {
        return v.to_string(scope).map_or(0, |s| glyx_text::family_id(&s.to_rust_string_lossy(scope.as_ref())));
    }
    if !v.is_object() { return 0; }
    let Some(o) = v.to_object(scope) else { return 0 };
    let family = get_str_prop(scope, o, "family").map(|s| s.to_string());
    let variations = get_str_prop(scope, o, "variations").map(|s| s.to_string());
    let features = get_str_prop(scope, o, "features").map(|s| s.to_string());
    if family.is_none() && variations.is_none() && features.is_none() { return 0; }
    glyx_text::font_id_with_features(family.as_deref(), variations.as_deref(), None, features.as_deref())
}

// __glyx_measure_text
//
// Returns `{ width, height }` (logical px) for `text` shaped at `fontSize`,
// wrapped to `maxWidth` (pass a large value like 1e6 for single-line). Used for
// table column auto-sizing and rich-text cursor/layout math.

pub fn measure_text_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let text      = args.get(0).to_string(scope).map(|s| s.to_rust_string_lossy(scope.as_ref())).unwrap_or_default();
    let font_size = args.get(1).number_value(scope).unwrap_or(14.0) as f32;
    let mw = args.get(2).number_value(scope).unwrap_or(0.0);
    let max_width = if mw.is_finite() && mw > 0.0 { mw as f32 } else { 1.0e6 };
    // Optional 4th arg: "bold" | "italic" | "bold italic" | omit for normal
    let style_str = args.get(3).to_string(scope).map(|s| s.to_rust_string_lossy(scope.as_ref())).unwrap_or_default();
    let bold   = style_str.contains("bold");
    let italic = style_str.contains("italic");
    // Optional 5th arg: absolute line height override (same units as fontSize).
    let lh = args.get(4).number_value(scope).unwrap_or(f64::NAN);
    let line_height = if lh.is_finite() && lh > 0.0 { Some(lh as f32) } else { None };
    // Optional 6th arg: the font text is shaped in (a `fontFamily` string, or `{ family, variations, features }`).
    let family = family_arg(scope, &args, 5);

    let (w, h) = if bold || italic || line_height.is_some() || family != 0 {
        let layout = state.text_measure.borrow_mut().styled_label_in(&text, font_size, max_width, bold, italic, line_height, family);
        (layout.width(), layout.height())
    } else {
        state.text_measure.borrow_mut().measure(&text, font_size, max_width)
    };

    let obj = v8::Object::new(scope);
    let wk = v8::String::new(scope, "width").unwrap();
    let wv = v8::Number::new(scope, w as f64);
    obj.set(scope, wk.into(), wv.into());
    let hk = v8::String::new(scope, "height").unwrap();
    let hv = v8::Number::new(scope, h as f64);
    obj.set(scope, hk.into(), hv.into());
    rv.set(obj.into());
}

// __glyx_text_char_at_x
//
// Returns the character index (0-based) nearest to `x` pixels from the left
// edge of `text` shaped at `fontSize` / `maxWidth`. Used by SelectableText for
// pointer hit-testing (mouse-down / drag → selection range).
//
// Signature: __glyx_text_char_at_x(text, fontSize, maxWidth, x) → number

pub fn text_char_at_x_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let text      = args.get(0).to_string(scope).map(|s| s.to_rust_string_lossy(scope.as_ref())).unwrap_or_default();
    let font_size = args.get(1).number_value(scope).unwrap_or(16.0) as f32;
    let mw        = args.get(2).number_value(scope).unwrap_or(0.0);
    let max_width = if mw.is_finite() && mw > 0.0 { mw as f32 } else { 1.0e6 };
    let target_x  = args.get(3).number_value(scope).unwrap_or(0.0) as f32;
    let style_str = args.get(4).to_string(scope).map(|s| s.to_rust_string_lossy(scope.as_ref())).unwrap_or_default();
    let bold   = style_str.contains("bold");
    let italic = style_str.contains("italic");

    let family = family_arg(scope, &args, 5);
    let idx = state.text_measure.borrow_mut().char_at_x_styled_in(&text, font_size, max_width, target_x, bold, italic, family);
    rv.set(v8::Number::new(scope, idx as f64).into());
}

// ── __glyx_text_pos_at ────────────────────────────────────────────────────────
//
// __glyx_text_cursor_x(text, fontSize, maxWidth, charIdx) -> number
//
// Inverse of __glyx_text_char_at_x: returns the X pixel offset of the cursor
// sitting at character index `charIdx` in `text` shaped at `fontSize` /
// `maxWidth`. Shapes `text` exactly once and reads the position directly off
// that single layout, so callers building up cursor X positions across a
// growing string (e.g. rich-text caret/selection math) get answers that are
// always consistent with one real shaping pass, unlike re-shaping successive
// substrings independently.

pub fn text_cursor_x_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let text      = args.get(0).to_string(scope).map(|s| s.to_rust_string_lossy(scope.as_ref())).unwrap_or_default();
    let font_size = args.get(1).number_value(scope).unwrap_or(16.0) as f32;
    let mw        = args.get(2).number_value(scope).unwrap_or(0.0);
    let max_width = if mw.is_finite() && mw > 0.0 { mw as f32 } else { 1.0e6 };
    let char_idx  = args.get(3).number_value(scope).unwrap_or(0.0).max(0.0) as usize;
    let style_str = args.get(4).to_string(scope).map(|s| s.to_rust_string_lossy(scope.as_ref())).unwrap_or_default();
    let bold   = style_str.contains("bold");
    let italic = style_str.contains("italic");

    let family = family_arg(scope, &args, 5);
    let x = state.text_measure.borrow_mut().cursor_x_at_styled_in(&text, font_size, max_width, char_idx, bold, italic, family);
    rv.set(v8::Number::new(scope, x as f64).into());
}

// ── Text hit-testing: __glyx_text_pos_at / __glyx_text_caret_at ──────────────
//
// `opts` is the Text node's OWN props object — the same keys passed to the
// `text` host element (`fontSize`, `fontWeight`, `fontStyle`, `lineHeight`,
// `textAlign`, `textScrollX`, `showCursor`) — plus `boxWidth`/`boxHeight`, the
// node's box size. It's parsed by the regular prop parser and mapped through
// `text_props` exactly like render.rs maps the node, so a hit-test resolves to
// the glyph actually drawn: no JS-side alignment, centering, scroll or
// wrap-width compensation (the previous positional signature needed callers
// to replicate those rules, and each consumer got a different subset wrong).
//
// Coordinates are relative to the text box's top-left, in screen space.
//
//   __glyx_text_pos_at(text, x, y, opts)       → character offset
//   __glyx_text_caret_at(text, offset, opts)   → { x, y, height } (box-relative)

fn text_geometry_from_opts(
    scope: &mut v8::ContextScope<'_, '_, v8::HandleScope<'_>>,
    opts:  v8::Local<v8::Value>,
) -> (glyx_text::TextStyle, glyx_text::TextBox) {
    let props = parse_props(scope, opts);
    let (w, h) = match opts.to_object(scope) {
        Some(o) => (
            get_num_prop(scope, o, "boxWidth").unwrap_or(0.0),
            get_num_prop(scope, o, "boxHeight").unwrap_or(0.0),
        ),
        None => (0.0, 0.0),
    };
    (
        crate::text_props::text_style(&props),
        crate::text_props::text_box(&props, w, h),
    )
}

pub fn text_pos_at_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let text = args.get(0).to_string(scope).map(|s| s.to_rust_string_lossy(scope.as_ref())).unwrap_or_default();
    let x    = args.get(1).number_value(scope).unwrap_or(0.0) as f32;
    let y    = args.get(2).number_value(scope).unwrap_or(0.0) as f32;
    let (style, bx) = text_geometry_from_opts(scope, args.get(3));

    let pos = state.text_measure.borrow_mut().hit_test(&text, &style, &bx, x, y);
    rv.set(v8::Number::new(scope, pos.offset as f64).into());
}

pub fn text_caret_at_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let text   = args.get(0).to_string(scope).map(|s| s.to_rust_string_lossy(scope.as_ref())).unwrap_or_default();
    let offset = args.get(1).number_value(scope).unwrap_or(0.0).max(0.0) as usize;
    let (style, bx) = text_geometry_from_opts(scope, args.get(2));

    let c = state.text_measure.borrow_mut()
        .caret_rect(&text, &style, &bx, glyx_text::TextPosition::new(offset));
    let obj = v8::Object::new(scope);
    for (key, val) in [("x", c.x), ("y", c.y), ("height", c.height)] {
        let k = v8::String::new(scope, key).unwrap();
        let v = v8::Number::new(scope, val as f64);
        obj.set(scope, k.into(), v.into());
    }
    rv.set(obj.into());
}

// Sync binding: __glyx_getEnv
//
// Returns the value of an environment variable as a string, or JS `null` if
// the variable is absent OR the name is not in the `env.allow` capability list.
//
// Returning null (rather than throwing) is intentional — a capability miss is
// not a programmer error; the app should handle missing values gracefully.

pub fn get_env_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:  v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let name = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope.as_ref()))
        .unwrap_or_default();

    // Silent null for undeclared names — does not reveal that the var exists.
    if !glyx_security::get().can_get_env(&name) {
        rv.set(v8::null(scope).into());
        return;
    }

    match std::env::var(&name) {
        Ok(val) => rv.set(v8::String::new(scope, &val).unwrap().into()),
        Err(_)  => rv.set(v8::null(scope).into()),
    }
}

// Async binding: __glyx_readFile

pub fn read_file_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let path = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope.as_ref()))
        .unwrap_or_default();

    // Capability gate — per-path glob check; throws a JS Error when denied.
    // M1: canonicalize then check -- TOCTOU-safe; open the returned canonical path.
    let path = match glyx_security::resolve_and_check_read(std::path::Path::new(&path)) {
        Ok(c)  => c.to_string_lossy().into_owned(),
        Err(e) => { throw_js_error(scope, &format!("fs.read denied: {e}")); return; }
    };

    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let (resolver, promise, queue_clone, redraw) = make_promise(scope, state);
    rv.set(promise.into());

    state.tokio.spawn(async move {
        let result = tokio::fs::read_to_string(&path)
            .await
            .map_err(|e| e.to_string());
        enqueue_completion(
            &queue_clone,
            redraw.as_ref(),
            Completion { resolver_ptr: resolver, result },
        );
    });
}

// Async binding: __glyx_readFileBytes
//
// Reads a file as raw bytes and returns a base64-encoded string.
// Used for binary files (images, PDFs, etc.) before uploading via fetch multipart.
//
// `__glyx_readFileBytes(path) -> Promise<string>`   (base64)

pub fn read_file_bytes_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let path = args.get(0).to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope.as_ref()))
        .unwrap_or_default();

    // M1: canonicalize then check -- TOCTOU-safe; open the returned canonical path.
    let path = match glyx_security::resolve_and_check_read(std::path::Path::new(&path)) {
        Ok(c)  => c.to_string_lossy().into_owned(),
        Err(e) => { throw_js_error(scope, &format!("fs.read denied: {e}")); return; }
    };

    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let (resolver, promise, queue_clone, redraw) = make_promise(scope, state);
    rv.set(promise.into());

    state.tokio.spawn(async move {
        let result = tokio::fs::read(&path)
            .await
            .map(|bytes| base64::engine::general_purpose::STANDARD.encode(&bytes))
            .map_err(|e| e.to_string());
        enqueue_completion(&queue_clone, redraw.as_ref(),
            Completion { resolver_ptr: resolver, result });
    });
}

// Scene graph bindings

pub fn create_node_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let id = state.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let node_type = parse_node_type(scope, args.get(0));
    let props = parse_props(scope, args.get(1));

    state.frame_scene.borrow_mut().push(SceneCommand::CreateNode { id, node_type, props });

    rv.set(v8::Number::new(scope, id as f64).into());
}

pub fn create_image_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let path = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope.as_ref()))
        .unwrap_or_default();

    // M2: gate local-path image loads behind fs.read capability.
    // data: URIs and http(s): URLs are not local filesystem reads -- skip the check.
    let is_local = !path.starts_with("data:")
        && !path.starts_with("http://")
        && !path.starts_with("https://");
    let path = if is_local {
        match glyx_security::resolve_and_check_read(std::path::Path::new(&path)) {
            Ok(c)  => c.to_string_lossy().into_owned(),
            Err(e) => { throw_js_error(scope, &format!("createImage denied: {e}")); return; }
        }
    } else {
        path
    };

    // Optional display-size hint (used to rasterize SVGs at the rendered size).
    let width  = args.get(1).number_value(scope).filter(|v| *v > 0.0).map(|v| v as f32);
    let height = args.get(2).number_value(scope).filter(|v| *v > 0.0).map(|v| v as f32);

    let id = state.next_image_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    state.frame_scene.borrow_mut().push(SceneCommand::CreateImage { id, path, width, height });

    rv.set(v8::Number::new(scope, id as f64).into());
}

pub fn append_child_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let parent_id = args.get(0).number_value(scope).unwrap_or_default() as u32;
    let child_id  = args.get(1).number_value(scope).unwrap_or_default() as u32;

    state.frame_scene.borrow_mut().push(SceneCommand::AppendChild { parent_id, child_id });

    rv.set(v8::Boolean::new(scope, true).into());
}

pub fn insert_before_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let parent_id = args.get(0).number_value(scope).unwrap_or_default() as u32;
    let child_id  = args.get(1).number_value(scope).unwrap_or_default() as u32;
    let before_id = args.get(2).number_value(scope).unwrap_or_default() as u32;

    state.frame_scene.borrow_mut().push(SceneCommand::InsertBefore { parent_id, child_id, before_id });

    rv.set(v8::Boolean::new(scope, true).into());
}

pub fn update_node_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let id    = args.get(0).number_value(scope).unwrap_or_default() as u32;
    let props = parse_props(scope, args.get(1));

    state.frame_scene.borrow_mut().push(SceneCommand::UpdateNode { id, props });
    rv.set(v8::Boolean::new(scope, true).into());
}

pub fn remove_node_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let id = args.get(0).number_value(scope).unwrap_or_default() as u32;
    state.frame_scene.borrow_mut().push(SceneCommand::RemoveNode { id });
    rv.set(v8::Boolean::new(scope, true).into());
}

pub fn set_root_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let id = args.get(0).number_value(scope).unwrap_or_default() as u32;
    state.frame_scene.borrow_mut().push(SceneCommand::SetRoot { id });
    rv.set(v8::Boolean::new(scope, true).into());
}

/// `__glyx_flushSceneOps(ops)` — sync. Batches append/insertBefore/update/
/// remove/setRoot into ONE JS→native call per React commit instead of one
/// call per op (`hostConfig.ts`'s `resetAfterCommit` flush point).
///
/// `createNode` is deliberately NOT part of this batch — it must stay a
/// synchronous, immediate call because React needs the new node's id back
/// right away (`createInstance` returns `{id}` synchronously, and later
/// host-config calls within the same commit reference that id). Every other
/// op's return value is unused by JS today, so those are safe to defer.
///
/// `ops` is ONE FLAT array — `[opcode, ...args, opcode, ...args, ...]` — not
/// an array of per-op arrays:
///   0 append(parentId, childId) · 1 insertBefore(parentId, childId, beforeId)
///   2 update(id, props)         · 3 remove(id)      · 4 setRoot(id)
///
/// Added after the FFI-overhead benchmark in `examples/bench-app` showed
/// QuickJS's virtualized-list ratio (2.3x slower than V8) matched almost
/// exactly its raw per-call native-crossing overhead ratio (also 2.3x) —
/// i.e. the remaining QuickJS gap on small, frequent-update workloads was
/// dominated by call COUNT, not by anything already fixed (JSON, locking).
///
/// Flattened (rather than an array of per-op arrays) after a follow-up
/// measurement: fixing an unrelated O(n²) removal-loop bug (`scene.rs`)
/// sped up V8's mass-teardown case (~8,000 removes in one commit) by ~64%
/// but QuickJS's by only ~28% — the *remaining* QuickJS-specific cost was
/// the per-op nested-array marshalling itself (`Array::iter::<Array>()`/
/// `get_index` per sub-array), not the Rust-side algorithm. One flat array
/// is a single JS allocation instead of N, and native reads it as one
/// buffer with a known per-opcode stride instead of unwrapping N arrays.
pub fn flush_scene_ops_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let Ok(ops) = v8::Local::<v8::Array>::try_from(args.get(0)) else {
        rv.set(v8::Boolean::new(scope, false).into());
        return;
    };
    let len = ops.length();
    let mut frame = state.frame_scene.borrow_mut();
    let get_u32 = |scope: &mut v8::PinScope<'_, '_, v8::Context>, arr: v8::Local<v8::Array>, idx: u32| -> u32 {
        arr.get_index(scope, idx).and_then(|v| v.number_value(scope)).unwrap_or_default() as u32
    };
    let mut i = 0u32;
    while i < len {
        let opcode = get_u32(scope, ops, i);
        match opcode {
            0 => {
                let parent_id = get_u32(scope, ops, i + 1);
                let child_id  = get_u32(scope, ops, i + 2);
                frame.push(SceneCommand::AppendChild { parent_id, child_id });
                i += 3;
            }
            1 => {
                let parent_id = get_u32(scope, ops, i + 1);
                let child_id  = get_u32(scope, ops, i + 2);
                let before_id = get_u32(scope, ops, i + 3);
                frame.push(SceneCommand::InsertBefore { parent_id, child_id, before_id });
                i += 4;
            }
            2 => {
                let id = get_u32(scope, ops, i + 1);
                let props_val = ops.get_index(scope, i + 2).unwrap_or_else(|| v8::undefined(scope).into());
                let props = parse_props(scope, props_val);
                frame.push(SceneCommand::UpdateNode { id, props });
                i += 3;
            }
            3 => {
                let id = get_u32(scope, ops, i + 1);
                frame.push(SceneCommand::RemoveNode { id });
                i += 2;
            }
            4 => {
                let id = get_u32(scope, ops, i + 1);
                frame.push(SceneCommand::SetRoot { id });
                i += 2;
            }
            // Unknown opcode — stop rather than risk misreading the rest of
            // the buffer with a wrong stride.
            _ => break,
        }
    }
    rv.set(v8::Boolean::new(scope, true).into());
}

/// `__glyx_set_focus(nodeId | null)` — sync.
/// Updates the global keyboard-focus registry. Called from JS on a control's
/// onFocus (with its node id) and onBlur (with `null`, if nothing else is
/// about to claim focus in the same tick).
pub fn set_focus_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    let arg = args.get(0);
    let id = if arg.is_null_or_undefined() {
        None
    } else {
        Some(arg.number_value(scope).unwrap_or_default() as u32)
    };
    state.frame_scene.borrow_mut().push(SceneCommand::SetFocus { id });
    rv.set(v8::Boolean::new(scope, true).into());
}

/// Lets JS detect whether the `a11y` Cargo feature was actually compiled in
/// (the snapshot stub in `snapshot.rs` returns `false`; this real binding —
/// only registered under `#[cfg(feature = "a11y")]` — overrides it with
/// `true`). Without this, JS has no way to know whether setting `role`/
/// `ariaLabel` props does anything at all.
#[cfg(feature = "a11y")]
pub fn has_a11y_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    _args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    rv.set(v8::Boolean::new(scope, true).into());
}

// Window control bindings

/// `__glyx_getScaleFactor() -> number`: physical pixels per logical pixel for the window (1 when there is no window).
pub fn get_scale_factor_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };
    let factor = state.window.as_ref().map(|c| (c.get_scale_factor)()).unwrap_or(1.0);
    rv.set(v8::Number::new(scope, factor).into());
}

pub fn get_window_size_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    if let Some(ctrl) = &state.window {
        let (w, h) = (ctrl.get_window_size)();
        let obj = v8::Object::new(scope);
        macro_rules! set_num {
            ($key:literal, $val:expr) => {
                let k = v8::String::new(scope, $key).unwrap();
                let v = v8::Number::new(scope, $val as f64);
                obj.set(scope, k.into(), v.into());
            };
        }
        set_num!("width",  w);
        set_num!("height", h);
        rv.set(obj.into());
    } else {
        rv.set(v8::null(scope).into());
    }
}

pub fn get_screen_size_callback(
    scope: &mut v8::PinScope<'_, '_, v8::Context>,
    args:   v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let ctx = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let data  = args.data();
    let ext   = v8::Local::<v8::External>::try_from(data).unwrap();
    let state = unsafe { &*(ext.value() as *const AsyncState) };

    if let Some(ctrl) = &state.window {
        if let Some((w, h)) = (ctrl.get_screen_size)() {
            let obj = v8::Object::new(scope);
            macro_rules! set_num {
                ($key:literal, $val:expr) => {
                    let k = v8::String::new(scope, $key).unwrap();
                    let v = v8::Number::new(scope, $val as f64);
                    obj.set(scope, k.into(), v.into());
                };
            }
            set_num!("width",  w);
            set_num!("height", h);
            rv.set(obj.into());
            return;
        }
    }
    rv.set(v8::null(scope).into());
}
