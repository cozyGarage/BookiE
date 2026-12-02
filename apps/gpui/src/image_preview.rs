pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_IMAGE_PIXELS: u64 = 32_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl ImageKind {
    pub fn format(self) -> gpui::ImageFormat {
        match self {
            Self::Png => gpui::ImageFormat::Png,
            Self::Jpeg => gpui::ImageFormat::Jpeg,
            Self::Gif => gpui::ImageFormat::Gif,
            Self::Webp => gpui::ImageFormat::Webp,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Gif => "GIF",
            Self::Webp => "WebP",
        }
    }
}

pub fn sniff(bytes: &[u8]) -> Option<ImageKind> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(ImageKind::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageKind::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageKind::Gif)
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageKind::Webp)
    } else {
        None
    }
}
fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn be16(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?)))
}

fn le16(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?)))
}

fn le24(bytes: &[u8], at: usize) -> Option<u32> {
    let part = bytes.get(at..at + 3)?;
    Some(u32::from(part[0]) | u32::from(part[1]) << 8 | u32::from(part[2]) << 16)
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    while at + 4 <= bytes.len() {
        if bytes[at] != 0xFF {
            return None;
        }
        let marker = bytes[at + 1];
        if marker == 0xFF {
            at += 1;
            continue;
        }
        if (0xD0..=0xD9).contains(&marker) || marker == 0x01 {
            at += 2;
            continue;
        }
        let length = be16(bytes, at + 2)? as usize;
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            return Some((be16(bytes, at + 7)?, be16(bytes, at + 5)?));
        }
        at += 2 + length;
    }
    None
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    match bytes.get(12..16)? {
        b"VP8X" => Some((le24(bytes, 24)? + 1, le24(bytes, 27)? + 1)),
        b"VP8L" => {
            let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8 " => Some((le16(bytes, 26)? & 0x3FFF, le16(bytes, 28)? & 0x3FFF)),
        _ => None,
    }
}

pub fn dimensions(bytes: &[u8], kind: ImageKind) -> Option<(u32, u32)> {
    match kind {
        ImageKind::Png => Some((be32(bytes, 16)?, be32(bytes, 20)?)),
        ImageKind::Gif => Some((le16(bytes, 6)?, le16(bytes, 8)?)),
        ImageKind::Jpeg => jpeg_dimensions(bytes),
        ImageKind::Webp => webp_dimensions(bytes),
    }
}

pub fn previewable(bytes: &[u8]) -> Option<ImageKind> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let kind = sniff(bytes)?;
    let (width, height) = dimensions(bytes, kind)?;
    let pixels = u64::from(width) * u64::from(height);
    (pixels > 0 && pixels <= MAX_IMAGE_PIXELS).then_some(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_formats_are_told_apart_by_their_first_bytes() {
        assert_eq!(
            sniff(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0]),
            Some(ImageKind::Png)
        );
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(ImageKind::Jpeg));
        assert_eq!(sniff(b"GIF89a\x01\x00"), Some(ImageKind::Gif));
        assert_eq!(sniff(b"GIF87a\x01\x00"), Some(ImageKind::Gif));
        assert_eq!(sniff(b"RIFF\x10\x00\x00\x00WEBPVP8 "), Some(ImageKind::Webp));
    }

    #[test]
    fn other_bytes_and_a_wave_file_are_not_images() {
        assert_eq!(sniff(b""), None);
        assert_eq!(sniff(b"plain text"), None);
        assert_eq!(sniff(b"RIFF\x10\x00\x00\x00WAVEfmt "), None);
        assert_eq!(sniff(b"RIFF"), None);
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
        ];
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes
    }

    #[test]
    fn a_large_image_is_not_previewed() {
        let mut big = png(8, 8);
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        assert_eq!(previewable(&big), None);
        big.truncate(MAX_IMAGE_BYTES);
        assert_eq!(previewable(&big), Some(ImageKind::Png));
    }

    #[test]
    fn dimensions_are_read_from_each_format_header() {
        assert_eq!(dimensions(&png(640, 480), ImageKind::Png), Some((640, 480)));
        assert_eq!(dimensions(b"GIF89a\x40\x01\xF0\x00", ImageKind::Gif), Some((320, 240)));
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01, 0xE0, 0x02, 0x80,
        ];
        assert_eq!(dimensions(&jpeg, ImageKind::Jpeg), Some((640, 480)));
        let mut webp = b"RIFF\x00\x00\x00\x00WEBPVP8X\x0A\x00\x00\x00\x00\x00\x00\x00".to_vec();
        webp.extend([0x7F, 0x02, 0x00, 0xDF, 0x01, 0x00]);
        assert_eq!(dimensions(&webp, ImageKind::Webp), Some((640, 480)));
        let mut lossless = b"RIFF\x00\x00\x00\x00WEBPVP8L\x05\x00\x00\x00\x2F".to_vec();
        lossless.extend((639u32 | 479 << 14).to_le_bytes());
        assert_eq!(dimensions(&lossless, ImageKind::Webp), Some((640, 480)));
    }

    #[test]
    fn a_picture_that_declares_too_many_pixels_is_not_previewed() {
        assert_eq!(previewable(&png(640, 480)), Some(ImageKind::Png));
        assert_eq!(
            previewable(&png(30_000, 30_000)),
            None,
            "a few bytes can declare gigabytes of pixels"
        );
        assert_eq!(previewable(&png(0, 10)), None);
        assert_eq!(
            previewable(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            None,
            "no header to read"
        );
    }
}
