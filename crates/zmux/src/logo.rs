//! Zmux brand mark geometry. The full-colour app icon is the committed artwork in
//! `assets/zmux-icon-256.png` and `assets/zmux.ico`; this module holds the in-app
//! single-colour mark: two Z strokes inside two square brackets, one stroke weight.

/// Side length of the design grid every coordinate below lives in.
pub const LOGO_GRID: f32 = 24.0;
/// Stroke weight of every line of the mark, in [`LOGO_GRID`] units (1 px at 16 px).
pub const LOGO_STROKE: f32 = 1.5;

/// One open polyline of the mark: centre-line points in [`LOGO_GRID`] coordinates.
pub type MarkStroke = [(f32, f32); 4];

/// Left bracket, right bracket, back Z, front Z.
pub const MARK_STROKES: [MarkStroke; 4] = [
    [(3.5, 5.0), (1.5, 5.0), (1.5, 19.0), (3.5, 19.0)],
    [(20.5, 5.0), (22.5, 5.0), (22.5, 19.0), (20.5, 19.0)],
    [(7.0, 5.5), (14.5, 5.5), (7.0, 12.0), (14.5, 12.0)],
    [(10.0, 9.0), (17.5, 9.0), (10.0, 15.5), (17.5, 15.5)],
];
