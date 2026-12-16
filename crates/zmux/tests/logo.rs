use zmux::logo::{logo_rects, LogoRect, LOGO_SEGMENTS};

#[test]
fn titlebar_rects_are_pixel_snapped_in_bounds_joined_and_never_merge() {
    for (size, stroke) in [
        (14.0, 1.0),
        (16.0, 1.0),
        (20.0, 1.0),
        (24.0, 1.5),
        (32.0, 2.0),
    ] {
        let rects = logo_rects(size, stroke);
        assert_eq!(rects.len(), LOGO_SEGMENTS.len());
        for r in &rects {
            for v in [r.left, r.top, r.width, r.height] {
                assert_eq!(v, v.round(), "{size}px rect not pixel snapped: {r:?}");
            }
            assert!(r.width >= 1.0 && r.height >= 1.0);
            assert!(r.left >= 0.0 && r.top >= 0.0);
            assert!(
                r.left + r.width <= size && r.top + r.height <= size,
                "{r:?} out of {size}"
            );
        }

        let overlaps = |a: &LogoRect, b: &LogoRect| {
            a.left < b.left + b.width
                && b.left < a.left + a.width
                && a.top < b.top + b.height
                && b.top < a.top + a.height
        };
        // Each L corner and the focal tick corner must visually join.
        for (a, b) in [(0, 1), (2, 3), (4, 5)] {
            assert!(
                overlaps(&rects[a], &rects[b]),
                "{size}px: strokes {a}/{b} do not join"
            );
        }
        // The two parallel rails must stay separated by at least one empty pixel.
        let outer_v = &rects[0];
        let inner_v = &rects[2];
        assert!(
            inner_v.left - (outer_v.left + outer_v.width) >= 1.0,
            "{size}px rails merged"
        );
        let inner_h = &rects[3];
        let outer_h = &rects[1];
        assert!(
            outer_h.top - (inner_h.top + inner_h.height) >= 1.0,
            "{size}px rails merged"
        );
    }
}
