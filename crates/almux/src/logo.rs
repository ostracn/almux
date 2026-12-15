//! Locus "Architectural L" brand mark.
//!
//! One geometry, two renderings:
//! - a pixel-snapped monotone mark for the 16px titlebar ([`logo_rects`]), and
//! - a warm white/orange/amber/red app icon on an obsidian tile for the Windows taskbar
//!   ([`render_icon_rgba`] + [`encode_ico`], committed as `assets/locus.ico`).
//!
//! Every stroke is axis-aligned, so the mark stays razor sharp at small sizes.

/// Side length of the design grid every coordinate below lives in.
pub const LOGO_GRID: f32 = 24.0;

/// Crisp white (outer rail).
pub const LOGO_WHITE: u32 = 0xf4f4f5;
/// Warm orange (inner rail).
pub const LOGO_ORANGE: u32 = 0xfb923c;
/// Amber-yellow (focal horizontal tick).
pub const LOGO_AMBER: u32 = 0xfacc15;
/// Coral-red (focal vertical tick).
pub const LOGO_RED: u32 = 0xef4444;
/// Obsidian app-icon tile.
pub const LOGO_TILE: u32 = 0x0c0c0e;

/// Stroke width of the colored app icon, in grid units.
pub const ICON_STROKE: f32 = 1.75;
/// Corner radius of the app-icon tile, as a fraction of its side.
pub const ICON_TILE_RADIUS: f32 = 0.22;
/// Sizes embedded into `assets/locus.ico`.
pub const ICO_SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

/// One axis-aligned stroke of the mark, in [`LOGO_GRID`] coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogoSegment {
    pub from: (f32, f32),
    pub to: (f32, f32),
    /// RGB color used by the warm app icon (the titlebar mark ignores it).
    pub color: u32,
}

/// The exact Architectural L geometry:
/// `M5.5 4.5V18.5H19.5`, `M9.5 4.5V14.5H19.5`, `M14 9.5H18.5`, `M14 5V9.5`.
pub const LOGO_SEGMENTS: [LogoSegment; 6] = [
    LogoSegment {
        from: (5.5, 4.5),
        to: (5.5, 18.5),
        color: LOGO_WHITE,
    },
    LogoSegment {
        from: (5.5, 18.5),
        to: (19.5, 18.5),
        color: LOGO_WHITE,
    },
    LogoSegment {
        from: (9.5, 4.5),
        to: (9.5, 14.5),
        color: LOGO_ORANGE,
    },
    LogoSegment {
        from: (9.5, 14.5),
        to: (19.5, 14.5),
        color: LOGO_ORANGE,
    },
    LogoSegment {
        from: (14.0, 9.5),
        to: (18.5, 9.5),
        color: LOGO_AMBER,
    },
    LogoSegment {
        from: (14.0, 5.0),
        to: (14.0, 9.5),
        color: LOGO_RED,
    },
];

/// A pixel rectangle used to draw one stroke of the monotone titlebar mark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogoRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Pixel-snapped rectangles for drawing the mark at `size_px` with `stroke_px` lines.
///
/// Edges are rounded to whole pixels so 1px strokes never straddle two pixel columns.
pub fn logo_rects(size_px: f32, stroke_px: f32) -> Vec<LogoRect> {
    let scale = size_px / LOGO_GRID;
    let half = stroke_px / 2.0;
    let thickness = stroke_px.round().max(1.0);
    LOGO_SEGMENTS
        .iter()
        .map(|seg| {
            let (x1, y1) = (seg.from.0.min(seg.to.0), seg.from.1.min(seg.to.1));
            let (x2, y2) = (seg.from.0.max(seg.to.0), seg.from.1.max(seg.to.1));
            if (x1 - x2).abs() < f32::EPSILON {
                let left = (x1 * scale - half).round();
                let top = (y1 * scale - half).round();
                let bottom = (y2 * scale + half).round();
                LogoRect {
                    left,
                    top,
                    width: thickness,
                    height: (bottom - top).max(thickness),
                }
            } else {
                let top = (y1 * scale - half).round();
                let left = (x1 * scale - half).round();
                let right = (x2 * scale + half).round();
                LogoRect {
                    left,
                    top,
                    width: (right - left).max(thickness),
                    height: thickness,
                }
            }
        })
        .collect()
}

fn distance_to_segment(px: f32, py: f32, seg: &LogoSegment) -> f32 {
    let (ax, ay) = seg.from;
    let (bx, by) = seg.to;
    let (dx, dy) = (bx - ax, by - ay);
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq <= f32::EPSILON {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
    };
    let (cx, cy) = (ax + t * dx, ay + t * dy);
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

fn inside_rounded_tile(x: f32, y: f32, side: f32) -> bool {
    let r = side * ICON_TILE_RADIUS;
    let cx = x.clamp(r, side - r);
    let cy = y.clamp(r, side - r);
    (x - cx).powi(2) + (y - cy).powi(2) <= r * r
}

fn channels(rgb: u32) -> [f32; 3] {
    [
        ((rgb >> 16) & 0xff) as f32,
        ((rgb >> 8) & 0xff) as f32,
        (rgb & 0xff) as f32,
    ]
}

/// Render the warm app icon as straight-alpha RGBA (row-major, top-down), `size × size`.
pub fn render_icon_rgba(size: u32) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let side = size as f32;
    let to_grid = LOGO_GRID / side;
    let half_stroke = ICON_STROKE / 2.0;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 3];
            let mut covered = 0u32;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = px as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                    let y = py as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                    if !inside_rounded_tile(x, y, side) {
                        continue;
                    }
                    let (gx, gy) = (x * to_grid, y * to_grid);
                    let color = LOGO_SEGMENTS
                        .iter()
                        .rev()
                        .find(|seg| distance_to_segment(gx, gy, seg) <= half_stroke)
                        .map_or(LOGO_TILE, |seg| seg.color);
                    let c = channels(color);
                    for (a, v) in acc.iter_mut().zip(c) {
                        *a += v;
                    }
                    covered += 1;
                }
            }
            if covered == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                let n = covered as f32;
                for a in acc {
                    out.push((a / n).round() as u8);
                }
                out.push(((covered * 255) as f32 / (SAMPLES * SAMPLES) as f32).round() as u8);
            }
        }
    }
    out
}

/// Encode straight-alpha RGBA images as a multi-size 32-bit BMP-based `.ico` file.
pub fn encode_ico(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut payloads: Vec<Vec<u8>> = Vec::with_capacity(images.len());
    for (size, rgba) in images {
        let w = *size;
        let mask_row = w.div_ceil(32) * 4;
        let pixel_bytes = w * w * 4;
        let mut img = Vec::with_capacity((40 + pixel_bytes + mask_row * w) as usize);
        img.extend_from_slice(&40u32.to_le_bytes());
        img.extend_from_slice(&(w as i32).to_le_bytes());
        img.extend_from_slice(&((w * 2) as i32).to_le_bytes());
        img.extend_from_slice(&1u16.to_le_bytes());
        img.extend_from_slice(&32u16.to_le_bytes());
        img.extend_from_slice(&0u32.to_le_bytes());
        img.extend_from_slice(&(pixel_bytes + mask_row * w).to_le_bytes());
        img.extend_from_slice(&[0u8; 16]);
        for row in (0..w).rev() {
            for col in 0..w {
                let i = ((row * w + col) * 4) as usize;
                let px = rgba.get(i..i + 4).unwrap_or(&[0, 0, 0, 0]);
                img.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
        }
        img.resize(img.len() + (mask_row * w) as usize, 0);
        payloads.push(img);
    }

    let count = images.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    let mut offset = 6 + 16 * u32::from(count);
    for ((size, _), payload) in images.iter().zip(&payloads) {
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += payload.len() as u32;
    }
    for payload in payloads {
        out.extend_from_slice(&payload);
    }
    out
}

/// The full `assets/locus.ico` contents, generated deterministically from [`LOGO_SEGMENTS`].
pub fn build_locus_ico() -> Vec<u8> {
    let images: Vec<(u32, Vec<u8>)> = ICO_SIZES
        .iter()
        .map(|&s| (s, render_icon_rgba(s)))
        .collect();
    encode_ico(&images)
}
