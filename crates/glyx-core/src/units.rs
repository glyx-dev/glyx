//! Layout units and physical pixels.
//!
//! By default (`window.units: 'physical'`) one layout unit is one physical pixel, as it always was. With `window.units: 'logical'` a layout
//! unit is a logical pixel: the display's scale factor says how many physical pixels it covers (2 on a Retina or 200% display, 1.75 at
//! 175%). Everything the app sees is then in layout units: the window size from the config and from `useWindowSize()`, the layout, the
//! pointer positions and the scroll distances. What the GPU surface, the damage rectangles and the OS see stays in physical pixels.
//!
//! A window's `ui_scale` is the number that turns layout units into physical pixels: 1 in physical mode.

/// How a window's units are chosen: set once from the config, read whenever the scale is needed (the display's scale can change while the
/// app runs: a window dragged to another monitor).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) struct UnitMode {
    /// `window.units: 'logical'`.
    pub logical: bool,
    /// `GLYX_SCALE_FACTOR`: the scale to use instead of the display's.
    pub override_scale: Option<f64>,
}

impl UnitMode {
    /// Physical pixels per layout unit, given the scale factor the display reports.
    pub fn scale_for(&self, display_scale: f64) -> f32 {
        if !self.logical { return 1.0; }
        let s = self.override_scale.unwrap_or(display_scale);
        // A reported 0 or NaN must not make a window of zero size.
        if s.is_finite() && s >= 0.25 { s as f32 } else { 1.0 }
    }

    /// The same for a window.
    pub fn scale(&self, window: &winit::window::Window) -> f32 {
        self.scale_for(window.scale_factor())
    }
}

/// A length in physical pixels as layout units.
#[inline]
pub(crate) fn to_layout(physical: f32, scale: f32) -> f32 { physical / scale }

/// A length in layout units as physical pixels.
#[inline]
#[allow(dead_code)] // the inverse of `to_layout`, kept with it for the tests
pub(crate) fn to_physical(layout: f32, scale: f32) -> f32 { layout * scale }

/// A rectangle `(x, y, w, h)` in layout units as physical pixels, rounded outward to whole pixels so that it still covers what it covered
/// (a damage rectangle that comes up a pixel short leaves a seam of stale pixels).
pub(crate) fn rect_to_physical_out(r: (f64, f64, f64, f64), scale: f32) -> (f64, f64, f64, f64) {
    let s = scale as f64;
    let (x0, y0) = ((r.0 * s).floor(), (r.1 * s).floor());
    let (x1, y1) = (((r.0 + r.2) * s).ceil(), ((r.1 + r.3) * s).ceil());
    (x0, y0, x1 - x0, y1 - y0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_mode_ignores_the_display_scale() {
        let m = UnitMode::default();
        assert_eq!(m.scale_for(2.0), 1.0);
        assert_eq!(m.scale_for(1.75), 1.0);
    }

    #[test]
    fn logical_mode_follows_the_display_or_the_override() {
        let m = UnitMode { logical: true, override_scale: None };
        assert_eq!(m.scale_for(2.0), 2.0);
        assert_eq!(m.scale_for(1.75), 1.75);
        let o = UnitMode { logical: true, override_scale: Some(1.5) };
        assert_eq!(o.scale_for(1.0), 1.5);
        // An override means nothing in physical mode.
        let p = UnitMode { logical: false, override_scale: Some(2.0) };
        assert_eq!(p.scale_for(1.0), 1.0);
    }

    #[test]
    fn a_nonsense_display_scale_is_one() {
        let m = UnitMode { logical: true, override_scale: None };
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, 0.1] {
            assert_eq!(m.scale_for(bad), 1.0, "{bad}");
        }
    }

    #[test]
    fn a_damage_rect_grows_to_whole_physical_pixels() {
        // 10.2..30.7 wide at 1.75x is 17.85..53.725: pixels 17 to 54.
        let (x, y, w, h) = rect_to_physical_out((10.2, 4.0, 20.5, 8.0), 1.75);
        assert_eq!((x, y, w, h), (17.0, 7.0, 37.0, 14.0));
        // At scale 1 a whole-pixel rect is itself.
        assert_eq!(rect_to_physical_out((3.0, 4.0, 5.0, 6.0), 1.0), (3.0, 4.0, 5.0, 6.0));
    }

    #[test]
    fn lengths_convert_both_ways() {
        assert_eq!(to_layout(1400.0, 1.75), 800.0);
        assert_eq!(to_physical(800.0, 1.75), 1400.0);
        assert_eq!(to_physical(to_layout(333.0, 2.0), 2.0), 333.0);
    }
}
