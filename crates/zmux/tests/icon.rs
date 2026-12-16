use std::path::PathBuf;

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
const SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

fn assets() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets")
}

fn u16_at(b: &[u8], i: usize) -> usize {
    u16::from_le_bytes([b[i], b[i + 1]]) as usize
}

fn u32_at(b: &[u8], i: usize) -> usize {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize
}

fn png_dims(png: &[u8]) -> (usize, usize, u8, u8) {
    assert_eq!(&png[..8], &PNG_MAGIC);
    assert_eq!(&png[12..16], b"IHDR");
    let be = |i: usize| u32::from_be_bytes([png[i], png[i + 1], png[i + 2], png[i + 3]]) as usize;
    (be(16), be(20), png[24], png[25])
}

#[test]
fn ico_holds_six_png_entries_and_the_256_entry_is_the_artwork() {
    let ico = std::fs::read(assets().join("zmux.ico")).expect("zmux.ico committed");
    let art = std::fs::read(assets().join("zmux-icon-256.png")).expect("artwork committed");
    assert_eq!(&ico[0..4], &[0, 0, 1, 0], "ICO magic");
    assert_eq!(u16_at(&ico, 4), SIZES.len());
    for (i, &size) in SIZES.iter().enumerate() {
        let e = 6 + i * 16;
        let dim = if size >= 256 { 0 } else { size as u8 };
        assert_eq!((ico[e], ico[e + 1]), (dim, dim), "dir dims of {size}");
        assert_eq!(u16_at(&ico, e + 6), 32, "bit count of {size}");
        let (len, off) = (u32_at(&ico, e + 8), u32_at(&ico, e + 12));
        let png = &ico[off..off + len];
        let (w, h, depth, colour) = png_dims(png);
        assert_eq!((w, h, depth, colour), (size as usize, size as usize, 8, 6));
        if size == 256 {
            assert_eq!(
                png,
                &art[..],
                "256 entry must equal the artwork byte for byte"
            );
        }
    }
}

#[test]
fn artwork_is_256_rgba_and_the_readme_copy_matches() {
    let art = std::fs::read(assets().join("zmux-icon-256.png")).expect("artwork committed");
    assert_eq!(png_dims(&art), (256, 256, 8, 6));
    let readme = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/zmux-icon-256.png");
    assert_eq!(
        std::fs::read(readme).expect("README artwork committed"),
        art
    );
}

#[test]
fn rc_embeds_the_ico_as_resource_one() {
    let rc = std::fs::read_to_string(assets().join("zmux.rc")).expect("zmux.rc committed");
    assert!(rc.contains("1 ICON \"zmux.ico\""));
}
