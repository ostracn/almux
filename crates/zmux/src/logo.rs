//! Zmux brand mark geometry. The full-colour app icon is the committed artwork in
//! `assets/zmux-icon-256.png` and `assets/zmux.ico` (source `assets/zmux-icon.svg`); this
//! module holds the in-app ribbon Z: three filled pieces, no tile, bars and diagonal.

/// Side length of the design grid every [`MARK_PIECES`] coordinate lives in.
pub const LOGO_GRID: f32 = 256.0;
/// Top-left of the ribbon inside [`LOGO_GRID`] (the tile margin the in-app mark drops).
pub const RIBBON_ORIGIN: f32 = 60.0;
/// Width and height of the ribbon, in [`LOGO_GRID`] units.
pub const RIBBON_SPAN: f32 = 136.0;
/// Bar thickness and the gap between a bar and the diagonal, in [`LOGO_GRID`] units.
pub const BAR: f32 = 32.0;
pub const GAP: f32 = 4.0;

/// One filled quad, clockwise from its top-left corner.
pub type MarkPiece = [(f32, f32); 4];

/// Top bar, bottom bar, diagonal, in [`LOGO_GRID`] coordinates.
pub const MARK_PIECES: [MarkPiece; 3] = [
    [(60.0, 60.0), (196.0, 60.0), (196.0, 92.0), (60.0, 92.0)],
    [(60.0, 164.0), (196.0, 164.0), (196.0, 196.0), (60.0, 196.0)],
    [(135.6, 96.0), (191.6, 96.0), (120.4, 160.0), (64.4, 160.0)],
];

/// Paint colours for [`MARK_PIECES`]: both bars take `bar`, the diagonal takes `diagonal`.
pub fn piece_colors<C: Copy>(bar: C, diagonal: C) -> [C; 3] {
    [bar, bar, diagonal]
}

/// The pieces in pixels of a `size` x `size` box, ribbon scaled to fill it. Bar thickness and
/// gap are rounded to whole pixels (gap at least 1) so the gaps stay crisp at 16 px.
pub fn snapped_pieces(size: f32) -> [MarkPiece; 3] {
    let k = size / RIBBON_SPAN;
    let bar = (BAR * k).round().max(1.0);
    let gap = (GAP * k).round().max(1.0);
    let map = |p: (f32, f32)| ((p.0 - RIBBON_ORIGIN) * k, (p.1 - RIBBON_ORIGIN) * k);
    let [top, _, mut diag] = MARK_PIECES.map(|q| q.map(map));
    let (y0, y1) = (bar + gap, size - bar - gap);
    diag = [
        (diag[0].0, y0),
        (diag[1].0, y0),
        (diag[2].0, y1),
        (diag[3].0, y1),
    ];
    let rect = |y: f32| {
        [
            (top[0].0, y),
            (top[1].0, y),
            (top[1].0, y + bar),
            (top[0].0, y + bar),
        ]
    };
    [rect(0.0), rect(size - bar), diag]
}
