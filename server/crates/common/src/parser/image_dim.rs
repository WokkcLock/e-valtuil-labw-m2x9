//! 零外部依赖的图片头尺寸探测与 MIME 识别工具。
//!
//! 支持解析 PNG (IHDR)、JPEG (SOF0..SOF15)、GIF (87a/89a) 与 WebP (VP8X/VP8/VP8L)
//! 的图片头部，所有解析路径严格使用边界检查，保证对任意畸形或截断输入均不 panic。

use std::path::Path;

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1A\n";
const VP8_START_CODE: [u8; 3] = [0x9D, 0x01, 0x2A];
const SVG_SCAN_LIMIT: usize = 512;

/// 从原始图片字节流头部探测 `(width, height)`（单位：像素）。
///
/// 无法识别格式、头部截断、校验失败或任一维度为 0 时返回 `None`。
pub fn probe_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(PNG_SIGNATURE) {
        return probe_png(bytes);
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        return probe_jpeg(bytes);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return probe_gif(bytes);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return probe_webp(bytes);
    }
    None
}

/// 优先根据魔数、其次根据路径扩展名识别图片的 MIME 类型。
///
/// 无法识别时回退返回 `"image/jpeg"`。
pub fn detect_image_mime(path: &str, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(PNG_SIGNATURE) {
        return "image/png";
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if is_svg_bytes(bytes) {
        return "image/svg+xml";
    }

    let clean_path = path.split(['?', '#']).next().unwrap_or(path);
    match Path::new(clean_path)
        .extension()
        .and_then(|ext| ext.to_str())
    {
        Some(ext) if ext.eq_ignore_ascii_case("png") => "image/png",
        Some(ext) if ext.eq_ignore_ascii_case("gif") => "image/gif",
        Some(ext) if ext.eq_ignore_ascii_case("webp") => "image/webp",
        Some(ext) if ext.eq_ignore_ascii_case("svg") => "image/svg+xml",
        _ => "image/jpeg",
    }
}

fn probe_png(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width > 0 && height > 0).then_some((width, height))
}

fn probe_gif(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 10 {
        return None;
    }
    let width = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let height = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    (width > 0 && height > 0).then_some((width, height))
}

fn probe_webp(bytes: &[u8]) -> Option<(u32, u32)> {
    let chunk = bytes.get(12..16)?;
    match chunk {
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let width = 1
                + (u32::from(bytes[24])
                    | (u32::from(bytes[25]) << 8)
                    | (u32::from(bytes[26]) << 16));
            let height = 1
                + (u32::from(bytes[27])
                    | (u32::from(bytes[28]) << 8)
                    | (u32::from(bytes[29]) << 16));
            Some((width, height))
        }
        b"VP8 " => {
            if bytes.len() < 30 || bytes[23..26] != VP8_START_CODE {
                return None;
            }
            let width = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
            let height = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
            (width > 0 && height > 0).then_some((width, height))
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2F {
                return None;
            }
            let b0 = u32::from(bytes[21]);
            let b1 = u32::from(bytes[22]);
            let b2 = u32::from(bytes[23]);
            let b3 = u32::from(bytes[24]);
            let width = 1 + (b0 | ((b1 & 0x3F) << 8));
            let height = 1 + ((b1 >> 6) | (b2 << 2) | ((b3 & 0x0F) << 10));
            Some((width, height))
        }
        _ => None,
    }
}

fn probe_jpeg(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i < bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        // Skip one or more 0xFF fill/padding bytes before the marker code.
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let marker = bytes[i];
        i += 1;

        match marker {
            // Stuffed byte, standalone TEM, RST0..RST7, or SOI (no length field).
            0x00 | 0x01 | 0xD0..=0xD8 => continue,
            // EOI or SOS: SOF must appear before scan data.
            0xD9 | 0xDA => return None,
            _ => {}
        }

        let len_bytes = bytes.get(i..i.checked_add(2)?)?;
        let seg_len = usize::from(u16::from_be_bytes([len_bytes[0], len_bytes[1]]));
        if seg_len < 2 {
            return None;
        }
        let next = i.checked_add(seg_len)?;
        if next > bytes.len() {
            return None;
        }

        if is_jpeg_sof_marker(marker) {
            if seg_len < 7 {
                return None;
            }
            let height = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
            let width = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
            return (width > 0 && height > 0).then_some((width, height));
        }

        i = next;
    }
    None
}

fn is_jpeg_sof_marker(marker: u8) -> bool {
    matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC)
}

fn is_svg_bytes(bytes: &[u8]) -> bool {
    let prefix = &bytes[..bytes.len().min(SVG_SCAN_LIMIT)];
    let stripped = prefix.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(prefix);
    let trimmed = trim_ascii_start_bytes(stripped);
    if has_svg_open_tag_prefix(trimmed) {
        return true;
    }
    if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case(b"<?xml") {
        return trimmed.windows(4).enumerate().any(|(idx, win)| {
            win.eq_ignore_ascii_case(b"<svg") && is_svg_tag_boundary(trimmed.get(idx + 4).copied())
        });
    }
    false
}

fn trim_ascii_start_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some((first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn has_svg_open_tag_prefix(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && bytes[..4].eq_ignore_ascii_case(b"<svg")
        && is_svg_tag_boundary(bytes.get(4).copied())
}

fn is_svg_tag_boundary(next: Option<u8>) -> bool {
    matches!(next, Some(b'>' | b'/')) || matches!(next, Some(b) if b.is_ascii_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_png(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(24);
        buf.extend_from_slice(b"\x89PNG\r\n\x1A\n");
        buf.extend_from_slice(&13u32.to_be_bytes()); // IHDR length
        buf.extend_from_slice(b"IHDR");
        buf.extend_from_slice(&width.to_be_bytes());
        buf.extend_from_slice(&height.to_be_bytes());
        buf
    }

    fn make_gif(sig: &[u8; 6], width: u16, height: u16) -> Vec<u8> {
        let mut buf = Vec::with_capacity(13);
        buf.extend_from_slice(sig);
        buf.extend_from_slice(&width.to_le_bytes());
        buf.extend_from_slice(&height.to_le_bytes());
        buf.extend_from_slice(&[0x80, 0x00, 0x00]); // packed / bg / aspect
        buf
    }

    fn make_webp_vp8x(width: u32, height: u32) -> Vec<u8> {
        assert!(width >= 1 && height >= 1);
        let w = width - 1;
        let h = height - 1;
        let mut buf = Vec::with_capacity(30);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&22u32.to_le_bytes());
        buf.extend_from_slice(b"WEBP");
        buf.extend_from_slice(b"VP8X");
        buf.extend_from_slice(&10u32.to_le_bytes());
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]); // flags + reserved
        buf.push((w & 0xFF) as u8);
        buf.push(((w >> 8) & 0xFF) as u8);
        buf.push(((w >> 16) & 0xFF) as u8);
        buf.push((h & 0xFF) as u8);
        buf.push(((h >> 8) & 0xFF) as u8);
        buf.push(((h >> 16) & 0xFF) as u8);
        buf
    }

    fn make_webp_vp8(width: u16, height: u16, scale_bits: u16) -> Vec<u8> {
        let mut buf = Vec::with_capacity(30);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&22u32.to_le_bytes());
        buf.extend_from_slice(b"WEBP");
        buf.extend_from_slice(b"VP8 ");
        buf.extend_from_slice(&10u32.to_le_bytes());
        buf.extend_from_slice(&[0x10, 0x00, 0x00]); // 3-byte frame tag (keyframe)
        buf.extend_from_slice(&[0x9D, 0x01, 0x2A]); // VP8 start code
        buf.extend_from_slice(&((width & 0x3FFF) | (scale_bits & 0xC000)).to_le_bytes());
        buf.extend_from_slice(&((height & 0x3FFF) | (scale_bits & 0xC000)).to_le_bytes());
        buf
    }

    fn make_webp_vp8l(width: u32, height: u32) -> Vec<u8> {
        assert!((1..=16384).contains(&width));
        assert!((1..=16384).contains(&height));
        let bits: u32 = (width - 1) | ((height - 1) << 14) | (1 << 28); // alpha bit set
        let mut buf = Vec::with_capacity(25);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&17u32.to_le_bytes());
        buf.extend_from_slice(b"WEBP");
        buf.extend_from_slice(b"VP8L");
        buf.extend_from_slice(&5u32.to_le_bytes());
        buf.push(0x2F); // VP8L signature
        buf.extend_from_slice(&bits.to_le_bytes());
        buf
    }

    fn append_jpeg_segment(buf: &mut Vec<u8>, marker: u8, payload: &[u8]) {
        buf.push(0xFF);
        buf.push(marker);
        let seg_len = (payload.len() + 2) as u16;
        buf.extend_from_slice(&seg_len.to_be_bytes());
        buf.extend_from_slice(payload);
    }

    fn make_jpeg_sof_payload(width: u16, height: u16) -> Vec<u8> {
        let mut payload = Vec::with_capacity(15);
        payload.push(8); // precision
        payload.extend_from_slice(&height.to_be_bytes());
        payload.extend_from_slice(&width.to_be_bytes());
        payload.push(3); // 3 components
        payload.extend_from_slice(&[1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
        payload
    }

    #[test]
    fn test_probe_png_valid_and_mime() {
        let png = make_png(1200, 1600);
        assert_eq!(probe_image_dimensions(&png), Some((1200, 1600)));
        assert_eq!(detect_image_mime("misleading.jpg", &png), "image/png");

        let tiny = make_png(1, 1);
        assert_eq!(probe_image_dimensions(&tiny), Some((1, 1)));
    }

    #[test]
    fn test_probe_png_invalid_or_truncated() {
        let mut bad_chunk = make_png(100, 200);
        bad_chunk[12..16].copy_from_slice(b"IDAT");
        assert_eq!(probe_image_dimensions(&bad_chunk), None);

        assert_eq!(probe_image_dimensions(&make_png(0, 200)), None);
        assert_eq!(probe_image_dimensions(&make_png(200, 0)), None);

        let full = make_png(300, 400);
        assert_eq!(probe_image_dimensions(&full[..23]), None);
        assert_eq!(probe_image_dimensions(&full[..8]), None);
    }

    #[test]
    fn test_probe_jpeg_sof0_and_mime() {
        let mut jpg = vec![0xFF, 0xD8];
        append_jpeg_segment(&mut jpg, 0xE0, b"JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00");
        append_jpeg_segment(&mut jpg, 0xDB, &[0u8; 65]);
        append_jpeg_segment(&mut jpg, 0xC0, &make_jpeg_sof_payload(800, 600));
        append_jpeg_segment(&mut jpg, 0xDA, &[1, 1, 0, 0, 63, 0]);
        jpg.extend_from_slice(&[0xFF, 0xD9]);

        assert_eq!(probe_image_dimensions(&jpg), Some((800, 600)));
        assert_eq!(detect_image_mime("cover.png", &jpg), "image/jpeg");
    }

    #[test]
    fn test_probe_jpeg_sof2_progressive_and_skips_exif_decoy() {
        let mut jpg = vec![0xFF, 0xD8];
        // APP1 segment containing a fake SOF0 inside EXIF payload that must be skipped.
        let mut fake_exif = b"Exif\x00\x00".to_vec();
        append_jpeg_segment(&mut fake_exif, 0xC0, &make_jpeg_sof_payload(160, 120));
        append_jpeg_segment(&mut jpg, 0xE1, &fake_exif);
        // Real progressive SOF2 frame header.
        append_jpeg_segment(&mut jpg, 0xC2, &make_jpeg_sof_payload(1024, 768));
        jpg.extend_from_slice(&[0xFF, 0xD9]);

        assert_eq!(probe_image_dimensions(&jpg), Some((1024, 768)));
        assert_eq!(detect_image_mime("progressive.bin", &jpg), "image/jpeg");
    }

    #[test]
    fn test_probe_jpeg_padding_restart_and_non_sof_cx_markers() {
        let mut jpg = vec![0xFF, 0xD8];
        // Multiple 0xFF padding bytes before TEM (0x01)
        jpg.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x01]);
        // Restart markers RST0..RST7 without length fields
        for rst in 0xD0..=0xD7 {
            jpg.extend_from_slice(&[0xFF, rst]);
        }
        // Stuffed byte 0xFF 0x00
        jpg.extend_from_slice(&[0xFF, 0x00]);
        // Non-SOF 0xCx markers: DHT (0xC4), JPG extension (0xC8), DAC (0xCC)
        append_jpeg_segment(&mut jpg, 0xC4, &[0x00, 0x01, 0x02, 0x03, 0x04, 0x05]);
        append_jpeg_segment(&mut jpg, 0xC8, &[0x00, 0x01, 0x02, 0x03, 0x04, 0x05]);
        append_jpeg_segment(&mut jpg, 0xCC, &[0x00, 0x01, 0x02, 0x03, 0x04, 0x05]);
        // Extra 0xFF padding before SOF0
        jpg.extend_from_slice(&[0xFF, 0xFF]);
        append_jpeg_segment(&mut jpg, 0xC0, &make_jpeg_sof_payload(640, 480));

        assert_eq!(probe_image_dimensions(&jpg), Some((640, 480)));
    }

    #[test]
    fn test_probe_jpeg_invalid_or_truncated() {
        // SOI only / trailing 0xFF
        assert_eq!(probe_image_dimensions(&[0xFF, 0xD8]), None);
        assert_eq!(probe_image_dimensions(&[0xFF, 0xD8, 0xFF]), None);
        // EOI before SOF
        assert_eq!(probe_image_dimensions(&[0xFF, 0xD8, 0xFF, 0xD9]), None);
        // SOS before SOF (even if SOF-like bytes appear after SOS)
        let mut sos_first = vec![0xFF, 0xD8];
        append_jpeg_segment(&mut sos_first, 0xDA, &[0x00]);
        append_jpeg_segment(&mut sos_first, 0xC0, &make_jpeg_sof_payload(100, 100));
        assert_eq!(probe_image_dimensions(&sos_first), None);
        // Segment length < 2 (0 and 1)
        assert_eq!(
            probe_image_dimensions(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x00]),
            None
        );
        assert_eq!(
            probe_image_dimensions(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x01]),
            None
        );
        // Segment length exceeding remaining buffer
        assert_eq!(
            probe_image_dimensions(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x20, 0x00, 0x01]),
            None
        );
        // SOF with seg_len < 7
        assert_eq!(
            probe_image_dimensions(&[0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x06, 0x08, 0x00, 0x10, 0x00]),
            None
        );
        // SOF with zero width / height
        let mut zero_w = vec![0xFF, 0xD8];
        append_jpeg_segment(&mut zero_w, 0xC0, &make_jpeg_sof_payload(0, 480));
        assert_eq!(probe_image_dimensions(&zero_w), None);

        let mut zero_h = vec![0xFF, 0xD8];
        append_jpeg_segment(&mut zero_h, 0xC0, &make_jpeg_sof_payload(640, 0));
        assert_eq!(probe_image_dimensions(&zero_h), None);

        // Non-0xFF garbage byte after SOI
        assert_eq!(probe_image_dimensions(&[0xFF, 0xD8, 0x00, 0x01]), None);
    }

    #[test]
    fn test_probe_gif87a_and_gif89a() {
        let gif87 = make_gif(b"GIF87a", 320, 240);
        assert_eq!(probe_image_dimensions(&gif87), Some((320, 240)));
        assert_eq!(detect_image_mime("anim.jpg", &gif87), "image/gif");

        let gif89 = make_gif(b"GIF89a", 640, 480);
        assert_eq!(probe_image_dimensions(&gif89), Some((640, 480)));
        assert_eq!(detect_image_mime("anim.bin", &gif89), "image/gif");

        assert_eq!(probe_image_dimensions(&gif89[..9]), None);
        assert_eq!(probe_image_dimensions(&make_gif(b"GIF89a", 0, 100)), None);
        assert_eq!(probe_image_dimensions(&make_gif(b"GIF87a", 100, 0)), None);
    }

    #[test]
    fn test_probe_webp_vp8x() {
        let vp8x = make_webp_vp8x(1920, 1080);
        assert_eq!(probe_image_dimensions(&vp8x), Some((1920, 1080)));
        assert_eq!(detect_image_mime("img.jpg", &vp8x), "image/webp");

        let large = make_webp_vp8x(70_000, 80_000);
        assert_eq!(probe_image_dimensions(&large), Some((70_000, 80_000)));

        assert_eq!(probe_image_dimensions(&vp8x[..29]), None);
    }

    #[test]
    fn test_probe_webp_vp8_lossy() {
        let vp8 = make_webp_vp8(512, 384, 0xC000);
        assert_eq!(probe_image_dimensions(&vp8), Some((512, 384)));
        assert_eq!(detect_image_mime("lossy.png", &vp8), "image/webp");

        // Invalid start code must return None
        let mut bad_start = make_webp_vp8(512, 384, 0);
        bad_start[23] = 0x00;
        assert_eq!(probe_image_dimensions(&bad_start), None);

        // Zero dimensions must return None
        assert_eq!(probe_image_dimensions(&make_webp_vp8(0, 384, 0)), None);
        assert_eq!(probe_image_dimensions(&make_webp_vp8(512, 0, 0)), None);

        // Truncated
        assert_eq!(probe_image_dimensions(&vp8[..29]), None);
    }

    #[test]
    fn test_probe_webp_vp8l_lossless() {
        let vp8l = make_webp_vp8l(1234, 5678);
        assert_eq!(probe_image_dimensions(&vp8l), Some((1234, 5678)));
        assert_eq!(detect_image_mime("lossless.jpg", &vp8l), "image/webp");

        let min = make_webp_vp8l(1, 1);
        assert_eq!(probe_image_dimensions(&min), Some((1, 1)));

        let max = make_webp_vp8l(16384, 16384);
        assert_eq!(probe_image_dimensions(&max), Some((16384, 16384)));

        // Wrong signature byte (must be 0x2F)
        let mut bad_sig = make_webp_vp8l(100, 200);
        bad_sig[20] = 0x2E;
        assert_eq!(probe_image_dimensions(&bad_sig), None);

        // Truncated
        assert_eq!(probe_image_dimensions(&vp8l[..24]), None);

        // Unknown WebP FourCC chunk
        let mut unknown = make_webp_vp8l(100, 200);
        unknown[12..16].copy_from_slice(b"VP8Z");
        assert_eq!(probe_image_dimensions(&unknown), None);
    }

    #[test]
    fn test_probe_empty_corrupt_and_all_truncated_prefixes_no_panic() {
        assert_eq!(probe_image_dimensions(&[]), None);
        assert_eq!(probe_image_dimensions(b"not an image"), None);

        let mut jpg = vec![0xFF, 0xD8];
        append_jpeg_segment(&mut jpg, 0xE0, b"JFIF\x00\x01");
        append_jpeg_segment(&mut jpg, 0xC0, &make_jpeg_sof_payload(320, 240));

        let samples = vec![
            make_png(100, 200),
            jpg,
            make_gif(b"GIF89a", 100, 200),
            make_webp_vp8x(100, 200),
            make_webp_vp8(100, 200, 0),
            make_webp_vp8l(100, 200),
        ];

        for sample in samples {
            for len in 0..sample.len() {
                let _ = probe_image_dimensions(&sample[..len]);
                let _ = detect_image_mime("asset.bin", &sample[..len]);
            }
        }
    }

    #[test]
    fn test_detect_image_mime_extension_fallback_and_svg_magic() {
        let empty: &[u8] = &[];
        let unknown = b"\x01\x02\x03\x04\x05";

        assert_eq!(detect_image_mime("OEBPS/images/fig1.png", empty), "image/png");
        assert_eq!(detect_image_mime("FIG1.PNG", unknown), "image/png");
        assert_eq!(detect_image_mime("anim.gif", unknown), "image/gif");
        assert_eq!(detect_image_mime("ANIM.GIF", empty), "image/gif");
        assert_eq!(detect_image_mime("art.webp", unknown), "image/webp");
        assert_eq!(detect_image_mime("ART.WEBP", empty), "image/webp");
        assert_eq!(detect_image_mime("ornament.svg", unknown), "image/svg+xml");
        assert_eq!(detect_image_mime("ORNAMENT.SVG", empty), "image/svg+xml");
        assert_eq!(detect_image_mime("photo.jpg", unknown), "image/jpeg");
        assert_eq!(detect_image_mime("photo.jpeg", unknown), "image/jpeg");
        assert_eq!(detect_image_mime("unknown.bmp", unknown), "image/jpeg");
        assert_eq!(detect_image_mime("no_extension", unknown), "image/jpeg");
        assert_eq!(detect_image_mime("", empty), "image/jpeg");

        // SVG magic bytes override unknown extension
        let svg_raw = b"  \n<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>";
        assert_eq!(detect_image_mime("icon.bin", svg_raw), "image/svg+xml");

        let svg_xml = b"\xEF\xBB\xBF<?xml version=\"1.0\"?><svg viewBox=\"0 0 10 10\"/>";
        assert_eq!(detect_image_mime("icon.dat", svg_xml), "image/svg+xml");
    }
}
