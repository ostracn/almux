use std::path::PathBuf;

use locus::logo::{
    build_locus_ico, encode_ico, logo_rects, render_icon_rgba, LogoRect, ICO_SIZES, LOGO_AMBER,
    LOGO_GRID, LOGO_ORANGE, LOGO_RED, LOGO_SEGMENTS, LOGO_TILE, LOGO_WHITE,
};

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn rgb_at(rgba: &[u8], size: u32, x: u32, y: u32) -> (u8, u8, u8, u8) {
    let i = ((y * size + x) * 4) as usize;
    (rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3])
}

fn close_to(actual: (u8, u8, u8, u8), rgb: u32) -> bool {
    let want = [(rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff];
    let got = [actual.0 as u32, actual.1 as u32, actual.2 as u32];
    actual.3 == 255 && want.iter().zip(got).all(|(w, g)| w.abs_diff(g) <= 6)
}

fn grid_to_px(v: f32, size: u32) -> u32 {
    (v / LOGO_GRID * size as f32) as u32
}

#[test]
fn logo_geometry_matches_the_locked_architectural_l_paths() {
    // M5.5 4.5V18.5H19.5 / M9.5 4.5V14.5H19.5 / M14 9.5H18.5 / M14 5V9.5
    let expected = [
        ((5.5, 4.5), (5.5, 18.5), LOGO_WHITE),
        ((5.5, 18.5), (19.5, 18.5), LOGO_WHITE),
        ((9.5, 4.5), (9.5, 14.5), LOGO_ORANGE),
        ((9.5, 14.5), (19.5, 14.5), LOGO_ORANGE),
        ((14.0, 9.5), (18.5, 9.5), LOGO_AMBER),
        ((14.0, 5.0), (14.0, 9.5), LOGO_RED),
    ];
    assert_eq!(LOGO_SEGMENTS.len(), expected.len());
    for (seg, (from, to, color)) in LOGO_SEGMENTS.iter().zip(expected) {
        assert_eq!((seg.from, seg.to, seg.color), (from, to, color));
        let axis_aligned = seg.from.0 == seg.to.0 || seg.from.1 == seg.to.1;
        assert!(axis_aligned, "every stroke must be axis aligned: {seg:?}");
        for v in [seg.from.0, seg.from.1, seg.to.0, seg.to.1] {
            assert!((0.0..=LOGO_GRID).contains(&v));
        }
    }
}

#[test]
fn warm_palette_is_white_plus_warm_and_tile_is_neutral_obsidian() {
    for warm in [LOGO_ORANGE, LOGO_AMBER, LOGO_RED] {
        let (r, g, b) = ((warm >> 16) & 0xff, (warm >> 8) & 0xff, warm & 0xff);
        assert!(
            r >= g && g >= b,
            "#{warm:06x} must be a warm (r >= g >= b) accent"
        );
        assert!(r > b + 0x80, "#{warm:06x} must be clearly warm");
    }
    let (r, g, b) = (
        (LOGO_WHITE >> 16) & 0xff,
        (LOGO_WHITE >> 8) & 0xff,
        LOGO_WHITE & 0xff,
    );
    assert!(r.min(g).min(b) >= 0xf0);
    let (r, g, b) = (
        (LOGO_TILE >> 16) & 0xff,
        (LOGO_TILE >> 8) & 0xff,
        LOGO_TILE & 0xff,
    );
    assert!(r.max(g).max(b) <= 0x14 && r.max(g).max(b) - r.min(g).min(b) <= 2);
}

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

#[test]
fn icon_raster_places_each_warm_stroke_on_an_obsidian_rounded_tile() {
    let size = 256;
    let rgba = render_icon_rgba(size);
    assert_eq!(rgba.len(), (size * size * 4) as usize);

    // Rounded corners are transparent, the tile body is obsidian.
    assert_eq!(rgb_at(&rgba, size, 0, 0).3, 0);
    assert_eq!(rgb_at(&rgba, size, size - 1, size - 1).3, 0);
    assert!(close_to(rgb_at(&rgba, size, 230, 40), LOGO_TILE));

    // A sample in the middle of every stroke carries that stroke's color.
    for seg in LOGO_SEGMENTS {
        let mx = (seg.from.0 + seg.to.0) / 2.0;
        let my = (seg.from.1 + seg.to.1) / 2.0;
        let px = rgb_at(&rgba, size, grid_to_px(mx, size), grid_to_px(my, size));
        assert!(close_to(px, seg.color), "stroke {seg:?} rendered as {px:?}");
    }

    for s in ICO_SIZES {
        let small = render_icon_rgba(s);
        assert_eq!(small.len(), (s * s * 4) as usize);
        assert!(
            small.chunks(4).any(|p| p[3] == 255),
            "{s}px icon must have opaque pixels"
        );
    }
}

#[test]
fn ico_encoding_has_valid_header_directory_and_bottom_up_bitmaps() {
    let ico = build_locus_ico();
    assert_eq!(&ico[0..4], &[0, 0, 1, 0], "ICO magic");
    assert_eq!(u16_at(&ico, 4) as usize, ICO_SIZES.len());

    for (i, &size) in ICO_SIZES.iter().enumerate() {
        let e = 6 + i * 16;
        let dim = if size >= 256 { 0 } else { size as u8 };
        assert_eq!((ico[e], ico[e + 1]), (dim, dim));
        assert_eq!(u16_at(&ico, e + 4), 1, "planes");
        assert_eq!(u16_at(&ico, e + 6), 32, "bit count");
        let len = u32_at(&ico, e + 8) as usize;
        let off = u32_at(&ico, e + 12) as usize;
        assert!(off + len <= ico.len(), "entry {size} out of bounds");
        assert_eq!(u32_at(&ico, off), 40, "BITMAPINFOHEADER size");
        assert_eq!(u32_at(&ico, off + 4), size);
        assert_eq!(u32_at(&ico, off + 8), size * 2, "XOR+AND height");
        let mask = size.div_ceil(32) * 4 * size;
        assert_eq!(len as u32, 40 + size * size * 4 + mask);
    }

    // Rows are stored bottom-up in BGRA order.
    let img = vec![
        255, 0, 0, 255, /* top-left red */ 0, 255, 0, 255, /* top-right green */
        0, 0, 255, 255, /* bottom-left blue */ 9, 8, 7, 128, /* bottom-right */
    ];
    let tiny = encode_ico(&[(2, img)]);
    let px = u32_at(&tiny, 6 + 12) as usize + 40;
    assert_eq!(
        &tiny[px..px + 4],
        &[255, 0, 0, 255],
        "first stored pixel = bottom-left blue"
    );
    assert_eq!(&tiny[px + 4..px + 8], &[7, 8, 9, 128]);
    assert_eq!(
        &tiny[px + 8..px + 12],
        &[0, 0, 255, 255],
        "then top-left red"
    );
}

#[test]
fn committed_locus_ico_matches_the_generator() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/locus.ico");
    let generated = build_locus_ico();
    if std::env::var_os("LOCUS_REGEN_ICON").is_some() {
        std::fs::write(&path, &generated).expect("write assets/locus.ico");
    }
    let committed = std::fs::read(&path).expect("assets/locus.ico must be committed");
    assert!(
        committed == generated,
        "assets/locus.ico is stale; regenerate with LOCUS_REGEN_ICON=1 cargo test -p locus --test logo"
    );

    let rc =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/locus.rc"))
            .expect("assets/locus.rc must be committed");
    assert!(
        rc.contains("1 ICON \"locus.ico\""),
        "window/taskbar icon must be resource id 1"
    );
}
