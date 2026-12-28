//! CPU rasteriser: draws a display list with tiny-skia (PNG export, plot preview, tests).

use cadcraft_color::Rgb;
use cadcraft_geom::{Bounds2, Vec2};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::{DisplayList, Kind};

/// A 2D view: world point at the image centre and pixels per drawing unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub center: Vec2,
    pub scale: f64,
    pub width: u32,
    pub height: u32,
}

impl View {
    pub fn to_screen(&self, p: Vec2) -> (f32, f32) {
        let x = (p.x - self.center.x) * self.scale + f64::from(self.width) / 2.0;
        let y = f64::from(self.height) / 2.0 - (p.y - self.center.y) * self.scale;
        (x as f32, y as f32)
    }
    /// Fit `b` with a margin fraction.
    pub fn fit(b: &Bounds2, width: u32, height: u32, margin: f64) -> View {
        if b.is_empty() {
            return View { center: Vec2::ZERO, scale: 1.0, width, height };
        }
        let w = b.width().max(1e-9);
        let h = b.height().max(1e-9);
        let s = (f64::from(width) / w).min(f64::from(height) / h) * (1.0 - margin);
        View { center: b.center(), scale: if s.is_finite() && s > 0.0 { s } else { 1.0 }, width, height }
    }
    /// The view of `window` (drawing units), filling the image: `width` × `height` pixels when both
    /// are given; otherwise the side given (default 1600 wide) with the other matching the window's
    /// shape, each side 16..=8192.
    pub fn of_window(window: &Bounds2, width: Option<u32>, height: Option<u32>) -> View {
        let aspect = if window.width() > 1e-12 && window.height() > 1e-12 { window.width() / window.height() } else { 1.0 };
        let side = |v: f64| v.round().clamp(16.0, 8192.0) as u32;
        let (w, h) = match (width, height) {
            (Some(w), Some(h)) => (side(f64::from(w)), side(f64::from(h))),
            (None, Some(h)) => (side(f64::from(h) * aspect), side(f64::from(h))),
            (w, None) => {
                let w = f64::from(w.unwrap_or(1600));
                (side(w), side(w / aspect))
            }
        };
        View::fit(window, w, h, 0.0)
    }
    pub fn world_bounds(&self) -> Bounds2 {
        let hw = f64::from(self.width) / 2.0 / self.scale;
        let hh = f64::from(self.height) / 2.0 / self.scale;
        Bounds2::new(self.center - Vec2::new(hw, hh), self.center + Vec2::new(hw, hh))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RasterOptions {
    pub background: Rgb,
    /// Line width in pixels for zero-lineweight lines.
    pub hairline: f32,
    /// Pixels per mm for lineweights (0 = ignore lineweights).
    pub px_per_mm: f32,
    pub antialias: bool,
}

impl Default for RasterOptions {
    fn default() -> Self {
        RasterOptions { background: Rgb(33, 40, 48), hairline: 1.0, px_per_mm: 0.0, antialias: true }
    }
}

/// Render to a pixmap. Returns `None` for zero or absurd sizes.
pub fn render(list: &DisplayList, view: &View, o: &RasterOptions) -> Option<Pixmap> {
    if view.width == 0 || view.height == 0 || view.width > 16384 || view.height > 16384 {
        return None;
    }
    let mut pm = Pixmap::new(view.width, view.height)?;
    pm.fill(tiny_skia::Color::from_rgba8(o.background.0, o.background.1, o.background.2, 255));
    paint_primitives(&mut pm, list, view, o, list.prims.iter(), (0.0, 0.0));
    Some(pm)
}

fn paint_primitives<'a>(
    pm: &mut Pixmap,
    list: &'a DisplayList,
    view: &View,
    o: &RasterOptions,
    prims: impl Iterator<Item = &'a crate::DPrim>,
    offset: (f32, f32),
) {
    let vis = view.world_bounds();
    let mut builder = PathBuilder::new();
    let to_screen = |q| {
        let (x, y) = view.to_screen(q);
        (x - offset.0, y - offset.1)
    };
    let mut prims = prims.peekable();
    let batch_lines = offset != (0.0, 0.0) && o.antialias && o.hairline == 1.0 && o.px_per_mm == 0.0;
    let add_line = |pb: &mut PathBuilder, points: &[Vec2]| {
        if let Some((first, rest)) = points.split_first() {
            let (x, y) = to_screen(*first);
            pb.move_to(x, y);
            for point in rest {
                let (x, y) = to_screen(*point);
                pb.line_to(x, y);
            }
        }
    };
    while let Some(p) = prims.next() {
        let c = p.display_rgb(o.background);
        let mut paint = Paint::default();
        // A transparent object blends with what is drawn under it.
        paint.set_color_rgba8(c.0, c.1, c.2, p.alpha());
        paint.anti_alias = o.antialias;
        let pts = list.points(p);
        match p.kind {
            Kind::Polyline => {
                let bb = Bounds2::from_points(pts.iter().copied());
                if !bb.intersects(&vis) {
                    continue;
                }
                let mut pb = std::mem::take(&mut builder);
                add_line(&mut pb, pts);
                // Adjacent hairlines of identical paint can share a path. Keep
                // separate subpaths so each segment retains its own round caps.
                if batch_lines {
                    while pb.len() < 2048 {
                        let Some(next) =
                            prims.next_if(|n| n.kind == Kind::Polyline && n.color == p.color && n.aci7 == p.aci7 && n.transparency == p.transparency)
                        else {
                            break;
                        };
                        let line = list.points(next);
                        if !Bounds2::from_points(line.iter().copied()).intersects(&vis) {
                            continue;
                        }
                        add_line(&mut pb, line);
                    }
                }
                if let Some(path) = pb.finish() {
                    let w = if o.px_per_mm > 0.0 && p.lw > 0.0 { (p.lw * o.px_per_mm).max(o.hairline) } else { o.hairline };
                    let stroke = Stroke { width: w, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
                    pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                    builder = path.clear();
                }
            }
            Kind::Tris | Kind::Mask => {
                if p.kind == Kind::Mask {
                    paint.set_color_rgba8(o.background.0, o.background.1, o.background.2, 255);
                }
                let mut pb = std::mem::take(&mut builder);
                for t in pts.chunks(3) {
                    if let [a, b, c] = t {
                        let (ax, ay) = to_screen(*a);
                        let (bx, by) = to_screen(*b);
                        let (cx, cy) = to_screen(*c);
                        pb.move_to(ax, ay);
                        pb.line_to(bx, by);
                        pb.line_to(cx, cy);
                        pb.close();
                    }
                }
                if let Some(path) = pb.finish() {
                    pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
                    builder = path.clear();
                }
            }
            Kind::Point => {
                if let Some(q) = pts.first() {
                    let (x, y) = to_screen(*q);
                    // Filled as a path: tiny-skia's anti-aliased `fill_rect` trips a debug
                    // assertion on rects under two pixels wide whose sides both fall mid-pixel.
                    if let Some(r) = tiny_skia::Rect::from_xywh(x - 0.5, y - 0.5, 1.5, 1.5) {
                        pm.fill_path(&PathBuilder::from_rect(r), &paint, FillRule::Winding, Transform::identity(), None);
                    }
                }
            }
            Kind::Infinite { ray } => {
                let (Some(base), Some(dir)) = (pts.first(), pts.get(1)) else { continue };
                let far = (vis.width() + vis.height()) * 2.0 + base.dist(vis.center());
                let a = if ray { *base } else { *base - *dir * far };
                let b = *base + *dir * far;
                let mut pb = std::mem::take(&mut builder);
                let (ax, ay) = to_screen(a);
                let (bx, by) = to_screen(b);
                pb.move_to(ax, ay);
                pb.line_to(bx, by);
                if let Some(path) = pb.finish() {
                    pm.stroke_path(&path, &paint, &Stroke { width: o.hairline, ..Default::default() }, Transform::identity(), None);
                    builder = path.clear();
                }
            }
        }
    }
}

/// CPU viewer path. Bin in painter order, then rasterize independent tiles with
/// a small guard band so caps, anti-aliasing and wipeouts cross edges cleanly.
#[cfg(not(target_arch = "wasm32"))]
pub fn render_viewer(list: &DisplayList, view: &View, background: Rgb, cancel: &std::sync::atomic::AtomicBool) -> Option<Pixmap> {
    use rayon::prelude::*;
    use std::sync::atomic::Ordering;
    let options = RasterOptions { background, ..Default::default() };
    if list.prims.len() < 4096 || view.width > 4096 || view.height > 4096 {
        return render(list, view, &options);
    }
    let mut image = Pixmap::new(view.width, view.height)?;
    // A fitted site plan may concentrate most geometry in one corner.
    // Subdivide finely enough to balance that work across CPU cores.
    let side = if list.prims.len() > 100_000 { 80 } else { 192 };
    const PAD: u32 = 3;
    let cols = view.width.div_ceil(side);
    let rows = view.height.div_ceil(side);
    let mut bins = vec![Vec::<u32>::new(); (cols * rows) as usize];
    let visible = view.world_bounds().expand(2.0 / view.scale);
    let mut refs = 0usize;
    for (index, prim) in list.prims.iter().enumerate() {
        if index % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let bounds = if matches!(prim.kind, Kind::Infinite { .. }) { visible } else { Bounds2::from_points(list.points(prim).iter().copied()) };
        if !bounds.intersects(&visible) {
            continue;
        }
        let (left, bottom) = view.to_screen(bounds.min);
        let (right, top) = view.to_screen(bounds.max);
        let tile = |x: f32, count: u32| ((x as u32) / side).min(count - 1);
        let xs = tile(left - 2.0, cols)..=tile(right + 2.0, cols);
        let ys = tile(top - 2.0, rows)..=tile(bottom + 2.0, rows);
        for row in ys {
            for col in xs.clone() {
                bins[(row * cols + col) as usize].push(index as u32);
                refs += 1;
            }
        }
        if refs > 12_000_000 {
            drop(bins);
            return render(list, view, &options);
        }
    }
    let color = tiny_skia::Color::from_rgba8(background.0, background.1, background.2, 255);
    let tiles: Option<Vec<_>> = bins
        .into_par_iter()
        .enumerate()
        .map(|(i, bin)| {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let x = (i as u32 % cols) * side;
            let y = (i as u32 / cols) * side;
            let width = side.min(view.width - x);
            let height = side.min(view.height - y);
            let mut tile = Pixmap::new(width + PAD * 2, height + PAD * 2)?;
            tile.fill(color);
            let offset = (x as f32 - PAD as f32, y as f32 - PAD as f32);
            paint_primitives(&mut tile, list, view, &options, bin.iter().map(|&id| &list.prims[id as usize]), offset);
            Some((x, y, width, height, tile))
        })
        .collect();
    for (x, y, width, height, tile) in tiles? {
        let bytes = (width * 4) as usize;
        for row in 0..height {
            let from = (((row + PAD) * tile.width() + PAD) * 4) as usize;
            let to = (((row + y) * view.width + x) * 4) as usize;
            image.data_mut()[to..to + bytes].copy_from_slice(&tile.data()[from..from + bytes]);
        }
    }
    Some(image)
}

/// Render and encode as PNG.
pub fn render_png(list: &DisplayList, view: &View, o: &RasterOptions) -> Option<Vec<u8>> {
    render(list, view, o)?.encode_png().ok()
}
