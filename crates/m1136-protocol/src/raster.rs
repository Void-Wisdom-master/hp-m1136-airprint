//! Monochrome 1-bit bitmap representation, PBM (P1/P4) codec,
//! and PWG-Raster (RaS2) decoder with Floyd-Steinberg dithering.

use crate::{ProtocolError, Result};

pub const MAX_PAGE_WIDTH: u32 = 16_384;
pub const MAX_PAGE_HEIGHT: u32 = 24_576;
pub const MAX_PAGE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_RAW_RASTER_BYTES: usize = 60 * 1024 * 1024;
pub const MAX_PAGES_PER_JOB: usize = 500;

/// Packed 1-bit MSB-first monochrome bitmap.
///
/// Bit value `1` = black (ink/toner), `0` = white (paper).
/// Each row is padded to a byte boundary (`width.div_ceil(8)` bytes).
/// Fields are private so callers cannot violate `data.len() == bytes_per_line() * height`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonoBitmap {
    width: u32,
    height: u32,
    dpi_x: u32,
    dpi_y: u32,
    data: Vec<u8>,
}

impl MonoBitmap {
    /// Creates a blank (all-white) monochrome bitmap.
    pub fn new_white(width: u32, height: u32, dpi_x: u32, dpi_y: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(ProtocolError::InvalidDimensions(
                "width and height must be > 0".into(),
            ));
        }
        if width > MAX_PAGE_WIDTH || height > MAX_PAGE_HEIGHT {
            return Err(ProtocolError::InvalidDimensions(format!(
                "dimensions {width}x{height} exceed safety limit {MAX_PAGE_WIDTH}x{MAX_PAGE_HEIGHT}"
            )));
        }
        let stride = width.div_ceil(8) as usize;
        let len = stride
            .checked_mul(height as usize)
            .ok_or_else(|| ProtocolError::InvalidDimensions("bitmap size overflow".into()))?;
        if len > MAX_PAGE_BYTES {
            return Err(ProtocolError::InvalidDimensions(format!(
                "bitmap size {len} exceeds safety limit {MAX_PAGE_BYTES}"
            )));
        }
        Ok(Self {
            width,
            height,
            dpi_x,
            dpi_y,
            data: vec![0u8; len],
        })
    }

    #[inline]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[inline]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[inline]
    pub fn dpi_x(&self) -> u32 {
        self.dpi_x
    }

    #[inline]
    pub fn dpi_y(&self) -> u32 {
        self.dpi_y
    }

    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    #[inline]
    pub fn bytes_per_line(&self) -> usize {
        self.width.div_ceil(8) as usize
    }

    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, black: bool) {
        if x >= self.width || y >= self.height {
            return;
        }
        let stride = self.bytes_per_line();
        let idx = (y as usize) * stride + (x as usize) / 8;
        let mask = 0x80u8 >> (x % 8);
        if black {
            self.data[idx] |= mask;
        } else {
            self.data[idx] &= !mask;
        }
    }

    #[inline]
    pub fn get_pixel(&self, x: u32, y: u32) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let stride = self.bytes_per_line();
        let idx = (y as usize) * stride + (x as usize) / 8;
        let mask = 0x80u8 >> (x % 8);
        (self.data[idx] & mask) != 0
    }

    /// Returns a copy whose width is padded with white pixels to a multiple of `align` pixels.
    pub fn padded_to_width_multiple(&self, align: u32) -> Result<Self> {
        if align == 0 || self.width % align == 0 {
            return Ok(self.clone());
        }
        let new_width = self
            .width
            .div_ceil(align)
            .checked_mul(align)
            .ok_or_else(|| {
                ProtocolError::InvalidDimensions("padded width overflow".into())
            })?;
        let mut out = Self::new_white(new_width, self.height, self.dpi_x, self.dpi_y)?;
        let src_stride = self.bytes_per_line();
        let dst_stride = out.bytes_per_line();
        for y in 0..self.height as usize {
            let s = y * src_stride;
            let d = y * dst_stride;
            out.data[d..d + src_stride].copy_from_slice(&self.data[s..s + src_stride]);
        }
        Ok(out)
    }
}

/// Decodes a Netpbm PBM image (both `P1` ASCII and `P4` binary rawbits).
pub fn decode_pbm(input: &[u8]) -> Result<MonoBitmap> {
    let mut pos = 0usize;

    let read_token = |data: &[u8], pos: &mut usize| -> Option<Vec<u8>> {
        while *pos < data.len() {
            let b = data[*pos];
            if b.is_ascii_whitespace() {
                *pos += 1;
            } else if b == b'#' {
                while *pos < data.len() && data[*pos] != b'\n' {
                    *pos += 1;
                }
            } else {
                break;
            }
        }
        if *pos >= data.len() {
            return None;
        }
        let start = *pos;
        while *pos < data.len() && !data[*pos].is_ascii_whitespace() && data[*pos] != b'#' {
            *pos += 1;
        }
        Some(data[start..*pos].to_vec())
    };

    let magic = read_token(input, &mut pos)
        .ok_or_else(|| ProtocolError::InvalidPbm("missing magic header".into()))?;
    let width_tok = read_token(input, &mut pos)
        .ok_or_else(|| ProtocolError::InvalidPbm("missing width".into()))?;
    let height_tok = read_token(input, &mut pos)
        .ok_or_else(|| ProtocolError::InvalidPbm("missing height".into()))?;

    let width: u32 = std::str::from_utf8(&width_tok)
        .map_err(|_| ProtocolError::InvalidPbm("non-UTF8 width".into()))?
        .parse()
        .map_err(|_| ProtocolError::InvalidPbm("invalid width integer".into()))?;
    let height: u32 = std::str::from_utf8(&height_tok)
        .map_err(|_| ProtocolError::InvalidPbm("non-UTF8 height".into()))?
        .parse()
        .map_err(|_| ProtocolError::InvalidPbm("invalid height integer".into()))?;

    let mut bmp = MonoBitmap::new_white(width, height, 600, 600)?;

    match magic.as_slice() {
        b"P4" => {
            // Skip exactly one whitespace byte after height.
            if pos >= input.len() || !input[pos].is_ascii_whitespace() {
                return Err(ProtocolError::InvalidPbm(
                    "missing whitespace delimiter before P4 binary payload".into(),
                ));
            }
            pos += 1;
            let expected = bmp
                .bytes_per_line()
                .checked_mul(height as usize)
                .ok_or_else(|| ProtocolError::InvalidDimensions("P4 payload size overflow".into()))?;
            if input.len() - pos < expected {
                return Err(ProtocolError::InvalidPbm(format!(
                    "truncated P4 payload: need {expected} bytes, got {}",
                    input.len() - pos
                )));
            }
            bmp.data.copy_from_slice(&input[pos..pos + expected]);
            // Clear any trailing unused bits in each row.
            let rem = width % 8;
            if rem != 0 {
                let mask = 0xFFu8 << (8 - rem);
                let stride = bmp.bytes_per_line();
                for y in 0..height as usize {
                    bmp.data[y * stride + stride - 1] &= mask;
                }
            }
        }
        b"P1" => {
            let mut x = 0u32;
            let mut y = 0u32;
            while y < height {
                let b = match input.get(pos) {
                    Some(&b) => {
                        pos += 1;
                        b
                    }
                    None => {
                        return Err(ProtocolError::InvalidPbm(
                            "truncated P1 ASCII payload".into(),
                        ));
                    }
                };
                if b.is_ascii_whitespace() {
                    continue;
                }
                if b == b'#' {
                    while pos < input.len() && input[pos] != b'\n' {
                        pos += 1;
                    }
                    continue;
                }
                let black = match b {
                    b'1' => true,
                    b'0' => false,
                    _ => {
                        return Err(ProtocolError::InvalidPbm(format!(
                            "unexpected P1 pixel byte: {b:?}"
                        )));
                    }
                };
                bmp.set_pixel(x, y, black);
                x += 1;
                if x == width {
                    x = 0;
                    y += 1;
                }
            }
        }
        _ => {
            return Err(ProtocolError::InvalidPbm(format!(
                "unsupported PBM magic: {:?}",
                String::from_utf8_lossy(&magic)
            )));
        }
    }

    Ok(bmp)
}

/// Encodes a `MonoBitmap` into a Netpbm `P4` binary PBM file.
pub fn encode_pbm_p4(bmp: &MonoBitmap) -> Vec<u8> {
    let header = format!("P4\n{} {}\n", bmp.width, bmp.height);
    let mut out = Vec::with_capacity(header.len() + bmp.data.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(&bmp.data);
    out
}

/// Key fields from a standard 1796-byte PWG-Raster (`RaS2`) page header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PwgPageHeader {
    pub hw_resolution_x: u32,
    pub hw_resolution_y: u32,
    pub width: u32,
    pub height: u32,
    pub bits_per_color: u32,
    pub bits_per_pixel: u32,
    pub bytes_per_line: u32,
    pub color_order: u32,
    pub color_space: u32,
    pub num_colors: u32,
}

impl PwgPageHeader {
    pub const SIZE: usize = 1796;

    // PWG / CUPS Raster ColorSpace values (big-endian uint32 at offset 416)
    pub const CS_W: u32 = 0; // DeviceGray / W
    pub const CS_SRGB: u32 = 19; // sRGB
    pub const CS_SGRAY: u32 = 18; // sGray
    pub const CS_BLACK: u32 = 3; // Black / K (1 = black)

    pub fn parse(buf: &[u8]) -> Result<Self> {
        if buf.len() < Self::SIZE {
            return Err(ProtocolError::InvalidPwgRaster(format!(
                "page header too short: need {} bytes, got {}",
                Self::SIZE,
                buf.len()
            )));
        }
        let u32_be = |off: usize| -> u32 {
            u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
        };
        // Standard PWG-Raster header layout (PWG 5102.4):
        //   0..64    PwgRaster[64]
        //  64..128   MediaColor[64]
        // 128..192   MediaType[64]
        // 192..256   PrintContentOptimize[64]
        // 256..268   Reserved
        // 268..272   CutMedia
        // 272..276   Duplex
        // 276..284   HWResolution[2]
        // 284..300   ImagingBoundingBox[4]
        // ...
        // 372..376   Width (pixels)
        // 376..380   Height (pixels)
        // 380..384   Reserved / Bits? -> Wait: per PWG 5102.4 Table 2:
        //   372 = Width
        //   376 = Height
        //   380 = MediaPosition? No: 380 = HWResolution? Wait, verify exact offsets:
        //   276 = HWResolution[0], 280 = HWResolution[1]
        //   352 = PageSize[0], 356 = PageSize[1]
        //   368 = Tumble
        //   372 = cupsWidth
        //   376 = cupsHeight
        //   380 = cupsMediaType
        //   384 = cupsBitsPerColor
        //   388 = cupsBitsPerPixel
        //   392 = cupsBytesPerLine
        //   396 = cupsColorOrder
        //   400 = cupsColorSpace
        //   420 = cupsNumColors
        Ok(Self {
            hw_resolution_x: u32_be(276),
            hw_resolution_y: u32_be(280),
            width: u32_be(372),
            height: u32_be(376),
            bits_per_color: u32_be(384),
            bits_per_pixel: u32_be(388),
            bytes_per_line: u32_be(392),
            color_order: u32_be(396),
            color_space: u32_be(400),
            num_colors: u32_be(420),
        })
    }

    /// Writes this header into a 1796-byte PWG-Raster page header buffer (useful for tests).
    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut buf = [0u8; Self::SIZE];
        buf[0..8].copy_from_slice(b"PwgRaste");
        buf[276..280].copy_from_slice(&self.hw_resolution_x.to_be_bytes());
        buf[280..284].copy_from_slice(&self.hw_resolution_y.to_be_bytes());
        buf[372..376].copy_from_slice(&self.width.to_be_bytes());
        buf[376..380].copy_from_slice(&self.height.to_be_bytes());
        buf[384..388].copy_from_slice(&self.bits_per_color.to_be_bytes());
        buf[388..392].copy_from_slice(&self.bits_per_pixel.to_be_bytes());
        buf[392..396].copy_from_slice(&self.bytes_per_line.to_be_bytes());
        buf[396..400].copy_from_slice(&self.color_order.to_be_bytes());
        buf[400..404].copy_from_slice(&self.color_space.to_be_bytes());
        buf[420..424].copy_from_slice(&self.num_colors.to_be_bytes());
        buf
    }
}

/// Decodes a PWG-Raster (`RaS2`) stream into one or more `MonoBitmap` pages.
pub fn decode_pwg_raster(input: &[u8]) -> Result<Vec<MonoBitmap>> {
    if input.len() < 4 || &input[0..4] != b"RaS2" {
        return Err(ProtocolError::InvalidPwgRaster(
            "missing RaS2 sync magic".into(),
        ));
    }

    let mut pos = 4usize;
    let mut pages = Vec::new();

    while pos < input.len() {
        if pages.len() >= MAX_PAGES_PER_JOB {
            return Err(ProtocolError::InvalidDimensions(format!(
                "job exceeds maximum page limit ({MAX_PAGES_PER_JOB})"
            )));
        }
        let hdr = PwgPageHeader::parse(&input[pos..])?;
        pos += PwgPageHeader::SIZE;

        if hdr.width == 0
            || hdr.height == 0
            || hdr.width > MAX_PAGE_WIDTH
            || hdr.height > MAX_PAGE_HEIGHT
        {
            return Err(ProtocolError::InvalidDimensions(format!(
                "invalid PWG page dimensions {}x{} (max {MAX_PAGE_WIDTH}x{MAX_PAGE_HEIGHT})",
                hdr.width, hdr.height
            )));
        }

        if hdr.bits_per_pixel != 1 && hdr.bits_per_pixel != 8 {
            return Err(ProtocolError::UnsupportedPwgFormat(format!(
                "unsupported bits_per_pixel={}, color_space={} (expected 1 or 8)",
                hdr.bits_per_pixel, hdr.color_space
            )));
        }

        let bpl = hdr.bytes_per_line as usize;
        let min_bpl = if hdr.bits_per_pixel == 1 {
            hdr.width.div_ceil(8) as usize
        } else {
            hdr.width as usize
        };
        if bpl < min_bpl {
            return Err(ProtocolError::InvalidPwgRaster(format!(
                "bytes_per_line ({bpl}) too small for width={} bpp={} (need >= {min_bpl})",
                hdr.width, hdr.bits_per_pixel
            )));
        }

        let height = hdr.height as usize;
        if bpl > MAX_RAW_RASTER_BYTES {
            return Err(ProtocolError::InvalidDimensions(format!(
                "bytes_per_line {bpl} exceeds safety limit {MAX_RAW_RASTER_BYTES}"
            )));
        }
        let total_raw = bpl
            .checked_mul(height)
            .ok_or_else(|| ProtocolError::InvalidDimensions("PWG raster size overflow".into()))?;
        if total_raw > MAX_RAW_RASTER_BYTES {
            return Err(ProtocolError::InvalidDimensions(format!(
                "PWG raster page size {total_raw} exceeds safety limit {MAX_RAW_RASTER_BYTES}"
            )));
        }
        let mut raw = Vec::with_capacity(total_raw);

        // PWG-Raster PackBits-style compression per line (PWG 5102.4 Section 4.3):
        //   line_repeat = next byte (0..=255), actual repeat count = line_repeat + 1
        //   while decoded bytes in line < bytes_per_line:
        //     cmd = next byte as i8
        //     if cmd >= 0 (0..=127): repeat next pixel (cmd + 1) times
        //     if cmd < 0  (-128..-1): read (-cmd + 1) literal pixels
        let pixel_bytes = if hdr.bits_per_pixel >= 8 {
            (hdr.bits_per_pixel / 8) as usize
        } else {
            1
        };

        let mut lines_done = 0usize;
        while lines_done < height {
            let line_repeat = (*input.get(pos).ok_or_else(|| {
                ProtocolError::InvalidPwgRaster("unexpected EOF reading line repeat".into())
            })?) as usize
                + 1;
            pos += 1;

            let mut line = Vec::with_capacity(bpl);
            while line.len() < bpl {
                let cmd = (*input.get(pos).ok_or_else(|| {
                    ProtocolError::InvalidPwgRaster("unexpected EOF reading packet control".into())
                })?) as i8;
                pos += 1;

                if cmd >= 0 {
                    let count = (cmd as usize) + 1;
                    let next_pos = pos.checked_add(pixel_bytes).ok_or_else(|| {
                        ProtocolError::InvalidPwgRaster("offset overflow reading repeated pixel".into())
                    })?;
                    if next_pos > input.len() {
                        return Err(ProtocolError::InvalidPwgRaster(
                            "unexpected EOF reading repeated pixel".into(),
                        ));
                    }
                    let px = &input[pos..next_pos];
                    pos = next_pos;
                    for _ in 0..count {
                        if line.len() + pixel_bytes > bpl {
                            let rem = bpl - line.len();
                            line.extend_from_slice(&px[..rem]);
                            break;
                        }
                        line.extend_from_slice(px);
                    }
                } else {
                    let count = (-(cmd as i16) + 1) as usize;
                    let byte_count = count.checked_mul(pixel_bytes).ok_or_else(|| {
                        ProtocolError::InvalidPwgRaster("literal run size overflow".into())
                    })?;
                    let next_pos = pos.checked_add(byte_count).ok_or_else(|| {
                        ProtocolError::InvalidPwgRaster("offset overflow reading literal pixels".into())
                    })?;
                    if next_pos > input.len() {
                        return Err(ProtocolError::InvalidPwgRaster(
                            "unexpected EOF reading literal pixels".into(),
                        ));
                    }
                    let take = byte_count.min(bpl - line.len());
                    line.extend_from_slice(&input[pos..pos + take]);
                    pos = next_pos;
                }
            }

            let actual_repeat = line_repeat.min(height - lines_done);
            for _ in 0..actual_repeat {
                raw.extend_from_slice(&line);
            }
            lines_done += actual_repeat;
        }

        let dpi_x = if hdr.hw_resolution_x > 0 {
            hdr.hw_resolution_x
        } else {
            600
        };
        let dpi_y = if hdr.hw_resolution_y > 0 {
            hdr.hw_resolution_y
        } else {
            600
        };

        let bmp = convert_pwg_page_to_mono(&hdr, &raw, dpi_x, dpi_y)?;
        pages.push(bmp);
    }

    Ok(pages)
}

fn convert_pwg_page_to_mono(
    hdr: &PwgPageHeader,
    raw: &[u8],
    dpi_x: u32,
    dpi_y: u32,
) -> Result<MonoBitmap> {
    let mut bmp = MonoBitmap::new_white(hdr.width, hdr.height, dpi_x, dpi_y)?;
    let bpl = hdr.bytes_per_line as usize;

    match hdr.bits_per_pixel {
        1 => {
            // In PWG black_1 (CS_BLACK=3), bit 1 = black, bit 0 = white.
            // In DeviceGray/sGray 1-bit (0 or 18), bit 0 = black, bit 1 = white.
            let invert = hdr.color_space != PwgPageHeader::CS_BLACK;
            let dst_stride = bmp.bytes_per_line();
            for y in 0..hdr.height as usize {
                let s = y * bpl;
                let d = y * dst_stride;
                let copy_len = dst_stride.min(bpl);
                if invert {
                    for i in 0..copy_len {
                        bmp.data[d + i] = !raw[s + i];
                    }
                } else {
                    bmp.data[d..d + copy_len].copy_from_slice(&raw[s..s + copy_len]);
                }
                let rem = hdr.width % 8;
                if rem != 0 {
                    let mask = 0xFFu8 << (8 - rem);
                    bmp.data[d + dst_stride - 1] &= mask;
                }
            }
            Ok(bmp)
        }
        8 => {
            // Convert 8-bit grayscale to 1-bit using Floyd-Steinberg dithering
            // with a 2-row sliding window (~40 KB at A4 600dpi instead of ~139 MB).
            // sGray/W: 0 = black, 255 = white. Black/K: 0 = white, 255 = black.
            let is_black_cs = hdr.color_space == PwgPageHeader::CS_BLACK;
            let w = hdr.width as usize;
            let h = hdr.height as usize;
            if bpl < w {
                return Err(ProtocolError::InvalidPwgRaster(format!(
                    "bytes_per_line ({bpl}) < width ({w}) for 8-bit grayscale"
                )));
            }
            let mut curr = vec![0.0f32; w];
            let mut next = vec![0.0f32; w];
            for y in 0..h {
                let row_off = y * bpl;
                for x in 0..w {
                    let v = raw[row_off + x] as f32;
                    let darkness = if is_black_cs { v } else { 255.0 - v };
                    curr[x] += darkness;
                }
                next.fill(0.0);
                for x in 0..w {
                    let old = curr[x];
                    let is_black = old >= 128.0;
                    if is_black {
                        bmp.set_pixel(x as u32, y as u32, true);
                    }
                    let new_val = if is_black { 255.0 } else { 0.0 };
                    let quant_err = old - new_val;
                    if x + 1 < w {
                        curr[x + 1] += quant_err * (7.0 / 16.0);
                    }
                    if y + 1 < h {
                        if x > 0 {
                            next[x - 1] += quant_err * (3.0 / 16.0);
                        }
                        next[x] += quant_err * (5.0 / 16.0);
                        if x + 1 < w {
                            next[x + 1] += quant_err * (1.0 / 16.0);
                        }
                    }
                }
                std::mem::swap(&mut curr, &mut next);
            }
            Ok(bmp)
        }
        other => Err(ProtocolError::UnsupportedPwgFormat(format!(
            "unsupported bits_per_pixel={other}, color_space={} (expected 1 or 8)",
            hdr.color_space
        ))),
    }
}

/// Encodes a single `MonoBitmap` into a minimal uncompressed-literal PWG-Raster (`RaS2`) stream.
/// Useful for unit/integration tests.
pub fn encode_pwg_raster_black1(bmp: &MonoBitmap) -> Vec<u8> {
    let bpl = bmp.bytes_per_line();
    let hdr = PwgPageHeader {
        hw_resolution_x: bmp.dpi_x,
        hw_resolution_y: bmp.dpi_y,
        width: bmp.width,
        height: bmp.height,
        bits_per_color: 1,
        bits_per_pixel: 1,
        bytes_per_line: bpl as u32,
        color_order: 0,
        color_space: PwgPageHeader::CS_BLACK,
        num_colors: 1,
    };
    let mut out = Vec::with_capacity(4 + PwgPageHeader::SIZE + bmp.data.len() + bmp.height as usize * 4);
    out.extend_from_slice(b"RaS2");
    out.extend_from_slice(&hdr.to_bytes());
    for y in 0..bmp.height as usize {
        out.push(0); // repeat = 1 line
        let row = &bmp.data[y * bpl..(y + 1) * bpl];
        let mut i = 0usize;
        while i < row.len() {
            let chunk = (row.len() - i).min(128);
            // Negative control byte means literal run of (-cmd + 1) bytes.
            let cmd = (-(chunk as i16 - 1)) as i8;
            if chunk == 1 {
                out.push(0); // repeat 1x
                out.push(row[i]);
            } else {
                out.push(cmd as u8);
                out.extend_from_slice(&row[i..i + chunk]);
            }
            i += chunk;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbm_p4_roundtrip() {
        let mut bmp = MonoBitmap::new_white(13, 5, 600, 600).unwrap();
        bmp.set_pixel(0, 0, true);
        bmp.set_pixel(12, 4, true);
        bmp.set_pixel(7, 2, true);
        let p4 = encode_pbm_p4(&bmp);
        let decoded = decode_pbm(&p4).unwrap();
        assert_eq!(bmp, decoded);
    }

    #[test]
    fn pbm_p1_decode() {
        let p1 = b"P1\n# comment\n4 2\n1 0 1 0\n0 1 0 1\n";
        let bmp = decode_pbm(p1).unwrap();
        assert_eq!(bmp.width, 4);
        assert_eq!(bmp.height, 2);
        assert!(bmp.get_pixel(0, 0));
        assert!(!bmp.get_pixel(1, 0));
        assert!(bmp.get_pixel(2, 0));
        assert!(bmp.get_pixel(1, 1));
    }

    #[test]
    fn pwg_raster_black1_roundtrip() {
        let mut bmp = MonoBitmap::new_white(32, 16, 600, 600).unwrap();
        for i in 0..16 {
            bmp.set_pixel(i, i, true);
            bmp.set_pixel(31 - i, i, true);
        }
        let pwg = encode_pwg_raster_black1(&bmp);
        let pages = decode_pwg_raster(&pwg).unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0], bmp);
    }

    #[test]
    fn pwg_raster_sgray8_dither() {
        let w = 8u32;
        let h = 4u32;
        let hdr = PwgPageHeader {
            hw_resolution_x: 600,
            hw_resolution_y: 600,
            width: w,
            height: h,
            bits_per_color: 8,
            bits_per_pixel: 8,
            bytes_per_line: w,
            color_order: 0,
            color_space: PwgPageHeader::CS_SGRAY,
            num_colors: 1,
        };
        let mut pwg = Vec::new();
        pwg.extend_from_slice(b"RaS2");
        pwg.extend_from_slice(&hdr.to_bytes());
        // 2 black lines (pixel value 0 in sGray)
        pwg.push(1); // repeat 2 lines
        pwg.push(7); // repeat 8 times
        pwg.push(0); // black
        // 2 white lines (pixel value 255 in sGray)
        pwg.push(1); // repeat 2 lines
        pwg.push(7); // repeat 8 times
        pwg.push(255); // white

        let pages = decode_pwg_raster(&pwg).unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].get_pixel(0, 0));
        assert!(pages[0].get_pixel(7, 1));
        assert!(!pages[0].get_pixel(0, 2));
        assert!(!pages[0].get_pixel(7, 3));
    }
}
