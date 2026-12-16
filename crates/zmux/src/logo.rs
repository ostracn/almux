//! Zmux brand mark geometry. The full-colour app icon is the committed artwork in
//! `assets/zmux-icon-256.png` and `assets/zmux.ico`; this module only holds the in-app mark.

/// Side length of the design grid every coordinate below lives in.
pub const LOGO_GRID: f32 = 24.0;

/// One axis-aligned stroke of the mark, in [`LOGO_GRID`] coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogoSegment {
    pub from: (f32, f32),
    pub to: (f32, f32),
}

pub const LOGO_SEGMENTS: [LogoSegment; 6] = [
    LogoSegment {
        from: (5.5, 4.5),
        to: (5.5, 18.5),
    },
    LogoSegment {
        from: (5.5, 18.5),
        to: (19.5, 18.5),
    },
    LogoSegment {
        from: (9.5, 4.5),
        to: (9.5, 14.5),
    },
    LogoSegment {
        from: (9.5, 14.5),
        to: (19.5, 14.5),
    },
    LogoSegment {
        from: (14.0, 9.5),
        to: (18.5, 9.5),
    },
    LogoSegment {
        from: (14.0, 5.0),
        to: (14.0, 9.5),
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
