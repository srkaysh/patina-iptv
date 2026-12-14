//! Drawing a [`SyncTicket`]'s code as a QR symbol (SVG) and reading it back
//! from a camera.
//!
//! Drawing and reading gray images build for `wasm32-unknown-unknown`; reading
//! a JPEG photo needs the `native` feature.

use std::fmt::Write as _;

use qrcodegen::{QrCode, QrCodeEcc};

use crate::{MAX_TICKET_LEN, SyncError, SyncTicket};

/// ISO/IEC 18004 standard quiet zone around a QR symbol, in modules.
const QUIET_ZONE_MODULES: i32 = 4;

/// Maximum pixel dimension accepted when decoding a camera JPEG.
#[cfg(all(feature = "native", not(target_family = "wasm")))]
const MAX_DECODE_DIMENSION: usize = 8192;

/// Encodes `ticket` into a self-contained SVG QR code with a white quiet zone.
///
/// # Errors
/// Returns [`SyncError::InvalidTicket`] if `ticket` is empty, exceeds
/// [`MAX_TICKET_LEN`], or cannot fit in a QR symbol.
pub fn encode_qr_svg(ticket: &str) -> Result<String, SyncError> {
    let trimmed = ticket.trim();
    if trimmed.is_empty() {
        return Err(SyncError::InvalidTicket("the code is empty"));
    }
    if trimmed.len() > MAX_TICKET_LEN {
        return Err(SyncError::InvalidTicket("the code is too long"));
    }
    let qr = QrCode::encode_text(trimmed, QrCodeEcc::Medium)
        .map_err(|_| SyncError::InvalidTicket("the code is too long"))?;
    Ok(qr_to_svg(&qr))
}

fn qr_to_svg(qr: &QrCode) -> String {
    let size = qr.size();
    let dim = size + QUIET_ZONE_MODULES * 2;
    let mut svg = String::with_capacity((size as usize) * (size as usize) * 8);
    let _ = write!(
        svg,
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {dim} {dim}' \
         shape-rendering='crispEdges'><rect width='100%' height='100%' fill='#ffffff'/><path d='"
    );
    for y in 0..size {
        let py = y + QUIET_ZONE_MODULES;
        let mut x = 0;
        while x < size {
            if qr.get_module(x, y) {
                let start = x;
                while x < size && qr.get_module(x, y) {
                    x += 1;
                }
                let run = x - start;
                let px = start + QUIET_ZONE_MODULES;
                let _ = write!(svg, "M{px} {py}h{run}v1h-{run}z");
            } else {
                x += 1;
            }
        }
    }
    svg.push_str("' fill='#000000'/></svg>");
    svg
}

/// Images up to this many pixels a side are also read at twice their size,
/// for a code that is small or out of focus.
const MAX_DOUBLED_SIDE: usize = 1080;

/// Reads a Patina library code off an 8-bit gray `width * height` image.
///
/// # Errors
/// Returns [`SyncError::InvalidTicket`] if the dimensions are invalid or the
/// image shows no Patina code.
pub fn decode_ticket_from_luma(
    width: usize,
    height: usize,
    luma: &[u8],
) -> Result<String, SyncError> {
    decode_luma_with(width, height, luma, is_sync_ticket)
}

/// Reads any non-empty UTF-8 text QR code off an 8-bit gray `width * height` image.
///
/// # Errors
/// Returns [`SyncError::InvalidTicket`] if the dimensions are invalid or no QR code is found.
pub fn decode_text_from_luma(
    width: usize,
    height: usize,
    luma: &[u8],
) -> Result<String, SyncError> {
    decode_luma_with(width, height, luma, |s| !s.is_empty())
}

fn decode_luma_with(
    width: usize,
    height: usize,
    luma: &[u8],
    accept: fn(&str) -> bool,
) -> Result<String, SyncError> {
    if width == 0 || height == 0 || width.checked_mul(height) != Some(luma.len()) {
        return Err(SyncError::InvalidTicket("invalid QR image dimensions"));
    }
    let image = Gray {
        width,
        pixels: luma.into(),
    };
    // The reader alone misses about a third of sharp, well-lit codes: which
    // ones changes with every few pixels of size, and with the preparation.
    read_with(&image.black_and_white(), accept)
        .or_else(|_| read_with(&image, accept))
        .or_else(|err| {
            if width.max(height) > MAX_DOUBLED_SIDE {
                return Err(err);
            }
            read_with(&image.doubled().black_and_white(), accept).map_err(|_| err)
        })
}

/// [`decode_ticket_from_luma`] for the middle square of a camera's frame, which
/// is what a square viewfinder shows. Its rows start `stride` bytes apart, and
/// nothing needs to follow the last row's pixels.
///
/// # Errors
/// As [`decode_ticket_from_luma`].
pub fn decode_ticket_from_frame(
    width: usize,
    height: usize,
    stride: usize,
    luma: &[u8],
) -> Result<String, SyncError> {
    decode_frame_with(width, height, stride, luma, is_sync_ticket)
}

/// [`decode_text_from_luma`] for the middle square of a camera's frame.
///
/// # Errors
/// As [`decode_text_from_luma`].
pub fn decode_text_from_frame(
    width: usize,
    height: usize,
    stride: usize,
    luma: &[u8],
) -> Result<String, SyncError> {
    decode_frame_with(width, height, stride, luma, |s| !s.is_empty())
}

fn decode_frame_with(
    width: usize,
    height: usize,
    stride: usize,
    luma: &[u8],
    accept: fn(&str) -> bool,
) -> Result<String, SyncError> {
    let needed = (height.checked_sub(1))
        .and_then(|rows| rows.checked_mul(stride))
        .and_then(|before_last| before_last.checked_add(width));
    if width == 0 || stride < width || needed.is_none_or(|needed| luma.len() < needed) {
        return Err(SyncError::InvalidTicket("invalid QR image dimensions"));
    }
    let side = width.min(height);
    let (left, top) = ((width - side) / 2, (height - side) / 2);
    let square: Vec<u8> = luma
        .chunks(stride)
        .skip(top)
        .take(side)
        .flat_map(|row| &row[left..left + side])
        .copied()
        .collect();
    decode_luma_with(side, side, &square, accept)
}

/// A gray image without padding.
struct Gray<'a> {
    width: usize,
    pixels: std::borrow::Cow<'a, [u8]>,
}

impl Gray<'_> {
    fn height(&self) -> usize {
        self.pixels.len() / self.width
    }

    /// Split at the one brightness that separates dark from light best (Otsu).
    fn black_and_white(&self) -> Gray<'static> {
        let mut histogram = [0u32; 256];
        for &pixel in self.pixels.iter() {
            histogram[usize::from(pixel)] += 1;
        }
        let all = self.pixels.len() as f64;
        let levels = (0..=u8::MAX).zip(histogram.map(f64::from));
        let sum: f64 = levels.clone().map(|(level, n)| f64::from(level) * n).sum();
        let (mut dark, mut dark_sum) = (0.0, 0.0);
        let (mut best, mut threshold) = (0.0, 0);
        for (level, n) in levels {
            dark += n;
            dark_sum += f64::from(level) * n;
            let light = all - dark;
            if dark > 0.0 && light > 0.0 {
                let apart = dark_sum / dark - (sum - dark_sum) / light;
                let score = dark * light * apart * apart;
                if score > best {
                    (best, threshold) = (score, level);
                }
            }
        }
        let split = |&pixel: &u8| if pixel > threshold { 255 } else { 0 };
        Gray {
            width: self.width,
            pixels: self.pixels.iter().map(split).collect(),
        }
    }

    /// Twice the size, with the pixels in between interpolated.
    fn doubled(&self) -> Gray<'static> {
        let (width, height) = (self.width, self.height());
        let at = |x: usize, y: usize| {
            u16::from(self.pixels[y.min(height - 1) * width + x.min(width - 1)])
        };
        let mut pixels = Vec::with_capacity(4 * self.pixels.len());
        for y in 0..2 * height {
            for x in 0..2 * width {
                let (x0, y0) = (x / 2, y / 2);
                let (x1, y1) = (x0 + x % 2, y0 + y % 2);
                let sum = at(x0, y0) + at(x1, y0) + at(x0, y1) + at(x1, y1);
                pixels.push((sum / 4) as u8);
            }
        }
        Gray {
            width: 2 * width,
            pixels: pixels.into(),
        }
    }
}

fn is_sync_ticket(trimmed: &str) -> bool {
    // Another version's code, too: importing it says what to update.
    matches!(
        SyncTicket::decode(trimmed),
        Ok(_) | Err(SyncError::Incompatible)
    )
}

fn read_with(image: &Gray<'_>, accept: fn(&str) -> bool) -> Result<String, SyncError> {
    let mut prepared =
        rqrr::PreparedImage::prepare_from_greyscale(image.width, image.height(), |x, y| {
            image.pixels[y * image.width + x]
        });
    let grids = prepared.detect_grids();
    if grids.is_empty() {
        return Err(SyncError::InvalidTicket("no QR code found in image"));
    }
    let mut saw_qr_text = false;
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            saw_qr_text = true;
            let trimmed = content.trim();
            if accept(trimmed) {
                return Ok(trimmed.to_owned());
            }
        }
    }
    if saw_qr_text {
        Err(SyncError::InvalidTicket(
            "QR code is not a Patina pairing code",
        ))
    } else {
        Err(SyncError::InvalidTicket("could not read QR code"))
    }
}

/// Decodes a JPEG photo (for example from a mobile camera capture) and
/// extracts a validated Patina device sync pairing code.
///
/// # Errors
/// Returns [`SyncError::InvalidTicket`] if the JPEG cannot be decoded, no QR
/// code is found, or the QR code does not contain a valid Patina sync ticket.
#[cfg(all(feature = "native", not(target_family = "wasm")))]
pub fn decode_ticket_from_jpeg(jpeg_bytes: &[u8]) -> Result<String, SyncError> {
    decode_jpeg_with(jpeg_bytes, is_sync_ticket)
}

/// Decodes a JPEG photo and extracts any non-empty UTF-8 QR code payload.
///
/// # Errors
/// Returns [`SyncError::InvalidTicket`] if the JPEG cannot be decoded or no QR code is found.
#[cfg(all(feature = "native", not(target_family = "wasm")))]
pub fn decode_text_from_jpeg(jpeg_bytes: &[u8]) -> Result<String, SyncError> {
    decode_jpeg_with(jpeg_bytes, |s| !s.is_empty())
}

#[cfg(all(feature = "native", not(target_family = "wasm")))]
fn decode_jpeg_with(jpeg_bytes: &[u8], accept: fn(&str) -> bool) -> Result<String, SyncError> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    if jpeg_bytes.is_empty() {
        return Err(SyncError::InvalidTicket("captured photo is empty"));
    }
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::Luma)
        .set_max_width(MAX_DECODE_DIMENSION)
        .set_max_height(MAX_DECODE_DIMENSION);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg_bytes), options);
    let luma = decoder
        .decode()
        .map_err(|_| SyncError::InvalidTicket("could not decode captured photo"))?;
    let (width, height) = decoder
        .dimensions()
        .ok_or(SyncError::InvalidTicket("captured photo has no dimensions"))?;
    decode_luma_with(width, height, &luma, accept)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_ticket() -> String {
        SyncTicket {
            purpose: crate::TicketPurpose::Share,
            endpoint_id: std::array::from_fn(|i| (i as u8).wrapping_mul(73)),
            relay_url: Some("https://use1-1.relay.synthetic.invalid./".to_owned()),
            direct_addrs: [
                "192.0.2.10:41234",
                "198.51.100.7:41234",
                "203.0.113.9:41234",
            ]
            .map(|addr| addr.parse().unwrap())
            .to_vec(),
            token: std::array::from_fn(|i| (i as u8).wrapping_mul(151) ^ 0x5A),
            device_name: "Living Room TV".to_owned(),
        }
        .encode()
    }

    /// A phone at arm's length needs coarse modules: the symbol of an ordinary
    /// code must stay small.
    #[test]
    fn an_ordinary_code_stays_coarse_enough_to_scan_off_a_screen() {
        let qr = QrCode::encode_text(&synthetic_ticket(), QrCodeEcc::Medium).unwrap();
        assert!(qr.size() <= 53, "{} modules a side", qr.size());
    }

    fn rasterize_qr_luma(payload: &str, scale: usize) -> (usize, usize, Vec<u8>) {
        let qr = QrCode::encode_text(payload, QrCodeEcc::Medium).unwrap();
        let modules = qr.size();
        let border = QUIET_ZONE_MODULES;
        let total = (modules + border * 2) as usize;
        let side = total * scale;
        let mut luma = vec![255u8; side * side];
        for my in 0..modules {
            for mx in 0..modules {
                if qr.get_module(mx, my) {
                    let bx = (mx + border) as usize * scale;
                    let by = (my + border) as usize * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            luma[(by + dy) * side + (bx + dx)] = 0;
                        }
                    }
                }
            }
        }
        (side, side, luma)
    }

    #[test]
    fn encodes_valid_svg_and_rejects_empty_or_oversized_tickets() {
        let ticket = synthetic_ticket();
        let svg = encode_qr_svg(&ticket).unwrap();
        assert!(svg.starts_with("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 "));
        assert!(svg.contains("<rect width='100%' height='100%' fill='#ffffff'/>"));
        assert!(svg.contains("<path d='M"));
        assert!(svg.ends_with("' fill='#000000'/></svg>"));

        assert!(encode_qr_svg("   ").is_err());
        assert!(encode_qr_svg(&"A".repeat(MAX_TICKET_LEN + 1)).is_err());
    }

    #[test]
    fn round_trips_sync_ticket_through_qr_luma() {
        let ticket = synthetic_ticket();
        let (w, h, luma) = rasterize_qr_luma(&ticket, 4);
        let decoded = decode_ticket_from_luma(w, h, &luma).unwrap();
        assert_eq!(decoded, ticket);
        assert!(SyncTicket::decode(&decoded).is_ok());
    }

    /// A 960 * 720 frame, its rows padded, of `payload`'s code in the middle of
    /// a dark screen: `side` pixels wide, turned by `degrees`, slightly blurred
    /// and grainy.
    fn frame_of(payload: &str, side: f32, degrees: f32) -> (usize, usize, usize, Vec<u8>) {
        const SAMPLES: i16 = 2;
        let (width, height, stride) = (960, 720, 984);
        let (dots, _, code) = rasterize_qr_luma(payload, 1);
        let (sin, cos) = degrees.to_radians().sin_cos();
        let light_at = |x: f32, y: f32| {
            let (x, y) = (x - 480.0, y - 360.0);
            let dot = |along: f32| (along / side + 0.5) * dots as f32;
            let (column, row) = (dot(x * cos + y * sin), dot(y * cos - x * sin));
            let inside = 0.0..dots as f32;
            if !inside.contains(&column) || !inside.contains(&row) {
                return 45;
            }
            match code[row as usize * dots + column as usize] {
                0 => 20,
                _ => 225,
            }
        };
        let mut grain = 1u32;
        let mut luma = vec![0x7F; stride * (height - 1) + width];
        for y in 0..height {
            for x in 0..width {
                let mut light = 0;
                for dy in 0..SAMPLES {
                    for dx in 0..SAMPLES {
                        // Over two pixels, as a lens a little out of focus.
                        let off = |d: i16| 2.0 * (f32::from(d) + 0.5) / f32::from(SAMPLES) - 0.5;
                        light += light_at(x as f32 + off(dx), y as f32 + off(dy));
                    }
                }
                grain = grain.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noisy = light / (SAMPLES * SAMPLES) + (grain >> 28) as i16 - 8;
                luma[y * stride + x] = noisy as u8;
            }
        }
        (width, height, stride, luma)
    }

    /// Nobody presses a shutter, so a code in plain view must not depend on the
    /// distance or the angle the device happens to be held at.
    #[test]
    fn reads_a_code_in_plain_view_at_any_distance_and_angle() {
        let ticket = synthetic_ticket();
        let mut missed = Vec::new();
        for side in [260.0, 345.0, 460.0] {
            for degrees in [2.0, 7.0, 15.0] {
                let (width, height, stride, luma) = frame_of(&ticket, side, degrees);
                if decode_ticket_from_frame(width, height, stride, &luma).as_ref() != Ok(&ticket) {
                    missed.push((side, degrees));
                }
            }
        }
        assert!(missed.is_empty(), "missed (size, angle): {missed:?}");
    }

    #[test]
    fn refuses_a_frame_shorter_than_its_dimensions() {
        let (width, height, stride, mut luma) = frame_of(&synthetic_ticket(), 400.0, 0.0);
        luma.pop();
        assert!(decode_ticket_from_frame(width, height, stride, &luma).is_err());
        assert!(decode_ticket_from_frame(width, height, width - 1, &luma).is_err());
        assert!(decode_ticket_from_frame(0, 0, 0, &[]).is_err());
    }

    /// The importing device then says which one to update.
    #[test]
    fn another_versions_code_is_read_too() {
        let (w, h, luma) = rasterize_qr_luma("PATINA-SYNC:9:ABC", 4);
        assert_eq!(
            decode_ticket_from_luma(w, h, &luma).unwrap(),
            "PATINA-SYNC:9:ABC"
        );
    }

    #[test]
    fn rejects_non_patina_qr_and_blank_images() {
        let (w, h, luma) = rasterize_qr_luma("https://example.invalid/not-patina", 4);
        let err = decode_ticket_from_luma(w, h, &luma).unwrap_err();
        assert_eq!(
            err,
            SyncError::InvalidTicket("QR code is not a Patina pairing code")
        );

        let blank = vec![255u8; 64 * 64];
        let err = decode_ticket_from_luma(64, 64, &blank).unwrap_err();
        assert_eq!(err, SyncError::InvalidTicket("no QR code found in image"));

        assert!(decode_ticket_from_luma(0, 10, &[]).is_err());
        assert!(decode_ticket_from_luma(10, 10, &[0u8; 5]).is_err());
    }

    #[cfg(all(feature = "native", not(target_family = "wasm")))]
    #[test]
    fn round_trips_sync_ticket_through_jpeg_and_rejects_bad_jpeg() {
        let ticket = synthetic_ticket();
        let (w, h, luma) = rasterize_qr_luma(&ticket, 4);
        let img = image::GrayImage::from_raw(w as u32, h as u32, luma).unwrap();
        let mut jpeg = std::io::Cursor::new(Vec::new());
        img.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
        let decoded = decode_ticket_from_jpeg(jpeg.get_ref()).unwrap();
        assert_eq!(decoded, ticket);

        assert!(decode_ticket_from_jpeg(&[]).is_err());
        assert!(decode_ticket_from_jpeg(b"not-a-jpeg").is_err());
    }

    #[test]
    fn decode_text_from_luma_reads_arbitrary_vpn_links_and_rejects_blank() {
        let link = "https://feed.example.test/sub?token=synthetic";
        let (w, h, luma) = rasterize_qr_luma(link, 4);
        assert_eq!(decode_text_from_luma(w, h, &luma).unwrap(), link);
        let blank = vec![255u8; 64 * 64];
        assert!(decode_text_from_luma(64, 64, &blank).is_err());
    }
}
