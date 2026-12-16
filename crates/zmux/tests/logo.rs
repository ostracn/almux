use zmux::logo::{piece_colors, snapped_pieces, BAR, GAP, LOGO_GRID, MARK_PIECES};
use zmux::theme::Theme;

#[test]
fn mark_is_three_filled_pieces_inside_the_grid() {
    assert_eq!(MARK_PIECES.len(), 3);
    for q in &MARK_PIECES {
        for &(x, y) in q {
            assert!((0.0..=LOGO_GRID).contains(&x) && (0.0..=LOGO_GRID).contains(&y));
        }
    }
}

#[test]
fn diagonal_ends_sit_one_gap_from_the_bars() {
    let [top, bottom, diag] = MARK_PIECES;
    assert_eq!(top[0], (60.0, 60.0));
    assert_eq!(top[2].1 - top[0].1, BAR);
    assert_eq!(bottom[2].1 - bottom[0].1, BAR);
    assert_eq!(diag[0].1 - top[2].1, GAP, "gap under the top bar");
    assert_eq!(bottom[0].1 - diag[2].1, GAP, "gap over the bottom bar");
    assert_eq!(diag[0].1, diag[1].1);
    assert_eq!(diag[2].1, diag[3].1);
    assert!(
        diag[1].0 > diag[0].0 && diag[0].0 > diag[3].0,
        "leans like a Z"
    );
}

#[test]
fn snapped_pieces_keep_whole_pixel_gaps_at_every_small_size() {
    for size in [12.0_f32, 14.0, 16.0, 18.0, 20.0, 24.0, 32.0, 48.0] {
        let [top, bottom, diag] = snapped_pieces(size);
        assert_eq!(top[0].1, 0.0);
        assert_eq!(
            bottom[2].1, size,
            "bottom bar ends on the box edge at {size}"
        );
        let (g1, g2) = (diag[0].1 - top[2].1, bottom[0].1 - diag[2].1);
        assert!(
            g1 >= 1.0 && g1 == g1.round() && g1 == g2,
            "gap {g1}/{g2} at {size}"
        );
        assert!(
            diag.iter().all(|p| p.0 >= 0.0 && p.0 <= size),
            "x inside box at {size}"
        );
    }
}

#[test]
fn at_16_px_bars_are_4_and_gaps_are_1() {
    let [top, bottom, diag] = snapped_pieces(16.0);
    assert_eq!((top[2].1, bottom[0].1), (4.0, 12.0));
    assert_eq!((diag[0].1, diag[2].1), (5.0, 11.0));
}

#[test]
fn bars_share_a_colour_and_the_diagonal_takes_the_second() {
    assert_eq!(piece_colors('b', 'd'), ['b', 'b', 'd']);
    assert_eq!(piece_colors('b', 'd').len(), MARK_PIECES.len());
}

#[test]
fn diagonal_grey_sits_between_the_white_bars_and_muted_grey() {
    let t = Theme::from_frosted(false);
    let (bar, diag, muted) = (t.text_primary(), t.text_secondary(), t.text_muted());
    assert!(bar.r > diag.r && diag.r > muted.r);
}
