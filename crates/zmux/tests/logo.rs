use zmux::logo::{LOGO_GRID, LOGO_STROKE, MARK_STROKES};

#[test]
fn mark_has_two_brackets_and_two_z_strokes() {
    assert_eq!(MARK_STROKES.len(), 4);
    for s in &MARK_STROKES {
        assert_eq!(s.len(), 4, "every stroke is a 3-segment polyline");
    }
}

#[test]
fn every_stroke_stays_inside_the_box_including_its_weight() {
    let half = LOGO_STROKE / 2.0;
    for s in &MARK_STROKES {
        for &(x, y) in s {
            assert!(x - half >= 0.0 && x + half <= LOGO_GRID, "x {x} out of box");
            assert!(y - half >= 0.0 && y + half <= LOGO_GRID, "y {y} out of box");
        }
    }
}

#[test]
fn brackets_mirror_each_other_about_the_vertical_axis() {
    let (l, r) = (MARK_STROKES[0], MARK_STROKES[1]);
    for (a, b) in l.iter().zip(&r) {
        assert_eq!(a.0, LOGO_GRID - b.0);
        assert_eq!(a.1, b.1);
    }
    // each bracket is vertically symmetric about the grid centre
    for s in [l, r] {
        for (a, b) in s.iter().zip(s.iter().rev()) {
            assert_eq!(a.1, LOGO_GRID - b.1);
            assert_eq!(a.0, b.0);
        }
    }
}

#[test]
fn z_strokes_are_z_shaped_same_size_and_inside_the_brackets() {
    for s in &MARK_STROKES[2..] {
        assert_eq!(s[0].1, s[1].1, "top bar horizontal");
        assert_eq!(s[2].1, s[3].1, "bottom bar horizontal");
        assert_eq!(s[0].0, s[2].0, "diagonal starts under the top bar start");
        assert_eq!(s[1].0, s[3].0);
        assert!(s[1].0 > s[0].0 && s[3].1 > s[1].1);
        let (min_x, max_x) = (MARK_STROKES[0][0].0, MARK_STROKES[1][0].0);
        assert!(s.iter().all(|p| p.0 > min_x + 1.0 && p.0 < max_x - 1.0));
    }
    let (a, b) = (MARK_STROKES[2], MARK_STROKES[3]);
    assert_eq!(a[1].0 - a[0].0, b[1].0 - b[0].0);
    assert_eq!(a[2].1 - a[0].1, b[2].1 - b[0].1);
}
