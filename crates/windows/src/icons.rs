//! The icons, drawn by their shapes at the size asked for, so they are crisp at any scaling. No picture files:
//! `build.rs` draws the program's own icon with this too.

/// What the icon by the clock says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Idle,
    /// With a ring filled by this many percent.
    Working(u8),
    /// A game or a stream: stepping aside.
    Aside,
    /// The page does not answer.
    Offline,
}

#[derive(Clone, Copy)]
enum Shape {
    /// From, to.
    Line(f32, f32, f32, f32),
    /// Outline of a box: left, top, width, height, corner.
    Box(f32, f32, f32, f32, f32),
    Dot(f32, f32, f32),
    /// A circle's arc: centre, radius, and how much of the circle from the top, clockwise.
    Arc(f32, f32, f32, f32),
}

/// A shape, the width of its line (0: filled) and its colour.
type Layer = (Shape, f32, [u8; 4]);

/// The tray icon on a light or a dark taskbar: `size`² pixels of straight RGBA.
pub fn tray(mark: Mark, size: u32, light: bool) -> Vec<u8> {
    let ink: [u8; 4] = if light { [0x17, 0x13, 0x1f, 0xff] } else { [0xf2, 0xef, 0xf6, 0xff] };
    let accent: [u8; 4] = if light { [0x90, 0x7a, 0xa9, 0xff] } else { [0xa7, 0x9b, 0xf5, 0xff] };
    let faded = [ink[0], ink[1], ink[2], 0x40];
    let dim = [ink[0], ink[1], ink[2], 0x78];
    // Lines at least a pixel and a quarter wide, or they fade at 100 %.
    let line = (1.7_f32).max(30.0 / size as f32);
    let mut layers: Vec<Layer> = Vec::new();
    match mark {
        Mark::Idle => tower(&mut layers, 1.0, line, ink),
        Mark::Offline => {
            tower(&mut layers, 1.0, line, dim);
            layers.push((Shape::Line(3.5, 3.5, 20.5, 20.5), line, ink));
        }
        Mark::Working(percent) => {
            tower(&mut layers, 0.6, line, ink);
            layers.push((Shape::Arc(12.0, 12.0, 11.0, 1.0), line, faded));
            layers.push((Shape::Arc(12.0, 12.0, 11.0, f32::from(percent.min(100)) / 100.0), line.max(2.0), accent));
        }
        Mark::Aside => {
            layers.push((Shape::Box(1.5, 6.0, 21.0, 12.5, 6.0), line, ink));
            layers.push((Shape::Line(5.5, 12.25, 10.0, 12.25), line, ink));
            layers.push((Shape::Line(7.75, 10.0, 7.75, 14.5), line, ink));
            layers.push((Shape::Dot(15.0, 13.5, line * 0.75), 0.0, ink));
            layers.push((Shape::Dot(18.0, 10.5, line * 0.75), 0.0, ink));
        }
    }
    draw(size, None, &layers)
}

/// The program's icon: the tower on a dark tile.
pub fn app(size: u32) -> Vec<u8> {
    let ink = [0xf2, 0xef, 0xf6, 0xff];
    let accent = [0xa7, 0x9b, 0xf5, 0xff];
    let line = (1.6_f32).max(28.0 / size as f32);
    let mut layers: Vec<Layer> = Vec::new();
    tower(&mut layers, 0.72, line, ink);
    layers.push((Shape::Dot(12.0, 14.6, 1.6), 0.0, accent));
    draw(size, Some(([0x1f, 0x1d, 0x2e, 0xff], 5.5)), &layers)
}

/// The PC's tower, as large as `scale` of the whole.
fn tower(layers: &mut Vec<Layer>, scale: f32, line: f32, color: [u8; 4]) {
    let at = |v: f32| 12.0 + (v - 12.0) * scale;
    let (left, top, width, height) = (at(5.0), at(2.5), 14.0 * scale, 19.0 * scale);
    layers.push((Shape::Box(left, top, width, height, 2.5 * scale), line, color));
    layers.push((Shape::Line(at(9.0), at(6.5), at(15.0), at(6.5)), line, color));
    layers.push((Shape::Line(at(9.0), at(10.0), at(15.0), at(10.0)), line, color));
    layers.push((Shape::Dot(at(14.8), at(16.5), line * 0.65), 0.0, color));
}

/// How far a point is from a shape's line, in units of the 24 by 24 sheet.
fn distance(shape: Shape, x: f32, y: f32) -> f32 {
    match shape {
        Shape::Line(x0, y0, x1, y1) => segment(x, y, x0, y0, x1, y1),
        Shape::Box(left, top, width, height, corner) => {
            let (dx, dy) =
                ((x - left - width / 2.0).abs() - width / 2.0 + corner, (y - top - height / 2.0).abs() - height / 2.0 + corner);
            (dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - corner).abs()
        }
        Shape::Dot(cx, cy, radius) => (x - cx).hypot(y - cy) - radius,
        Shape::Arc(cx, cy, radius, part) => {
            let turn = ((x - cx).atan2(cy - y) / std::f32::consts::TAU).rem_euclid(1.0);
            if part >= 1.0 || turn <= part {
                ((x - cx).hypot(y - cy) - radius).abs()
            } else {
                // Round ends.
                let end = |turn: f32| {
                    let angle = turn * std::f32::consts::TAU;
                    (x - cx - radius * angle.sin()).hypot(y - cy + radius * angle.cos())
                };
                if part <= 0.0 { f32::MAX } else { end(0.0).min(end(part)) }
            }
        }
    }
}

fn segment(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let (dx, dy) = (x1 - x0, y1 - y0);
    let along = (((x - x0) * dx + (y - y0) * dy) / (dx * dx + dy * dy).max(f32::EPSILON)).clamp(0.0, 1.0);
    (x - x0 - along * dx).hypot(y - y0 - along * dy)
}

fn draw(size: u32, tile: Option<([u8; 4], f32)>, layers: &[Layer]) -> Vec<u8> {
    let unit = 24.0 / size as f32;
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = ((i as u32 % size) as f32 + 0.5) * unit;
        let y = ((i as u32 / size) as f32 + 0.5) * unit;
        if let Some((color, corner)) = tile {
            let (dx, dy) = ((x - 12.0).abs() - 12.0 + corner, (y - 12.0).abs() - 12.0 + corner);
            let out = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - corner;
            over(pixel, color, (0.5 - out / unit).clamp(0.0, 1.0));
        }
        for &(shape, width, color) in layers {
            let edge = distance(shape, x, y) - width / 2.0;
            over(pixel, color, (0.5 - edge / unit).clamp(0.0, 1.0));
        }
    }
    pixels
}

fn over(pixel: &mut [u8], color: [u8; 4], cover: f32) {
    let alpha = cover * f32::from(color[3]) / 255.0;
    if alpha <= 0.0 {
        return;
    }
    let under = f32::from(pixel[3]) / 255.0;
    let both = alpha + under * (1.0 - alpha);
    for c in 0..3 {
        pixel[c] = ((f32::from(color[c]) * alpha + f32::from(pixel[c]) * under * (1.0 - alpha)) / both).round() as u8;
    }
    pixel[3] = (both * 255.0).round() as u8;
}

/// An `.ico` file of the program's icon.
pub fn ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&size| dib(size, &app(size))).collect();
    let mut out = vec![0, 0, 1, 0];
    out.extend((sizes.len() as u16).to_le_bytes());
    let mut at = 6 + 16 * sizes.len();
    for (&size, image) in sizes.iter().zip(&images) {
        let side = if size >= 256 { 0 } else { size as u8 };
        out.extend([side, side, 0, 0, 1, 0, 32, 0]);
        out.extend((image.len() as u32).to_le_bytes());
        out.extend((at as u32).to_le_bytes());
        at += image.len();
    }
    images.iter().for_each(|image| out.extend_from_slice(image));
    out
}

/// A picture as an icon file holds it: a bitmap header for twice the height, BGRA from the bottom up, an empty mask.
fn dib(size: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for number in [40, size, size * 2] {
        out.extend(number.to_le_bytes());
    }
    out.extend([1, 0, 32, 0]);
    out.resize(40, 0);
    for row in rgba.chunks_exact(size as usize * 4).rev() {
        for p in row.as_chunks::<4>().0 {
            out.extend([p[2], p[1], p[0], p[3]]);
        }
    }
    out.resize(out.len() + (size.div_ceil(32) * 4 * size) as usize, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mark_draws_something_else_at_every_size() {
        for size in [16, 20, 24, 32] {
            let marks = [Mark::Idle, Mark::Working(40), Mark::Aside, Mark::Offline].map(|m| tray(m, size, false));
            for (i, a) in marks.iter().enumerate() {
                assert_eq!(a.len(), (size * size * 4) as usize);
                assert!(a.as_chunks::<4>().0.iter().any(|p| p[3] > 200), "solid lines at {size}");
                assert!(marks[..i].iter().all(|b| a != b));
            }
            assert_ne!(tray(Mark::Working(20), size, false), tray(Mark::Working(70), size, false));
        }
    }
}
