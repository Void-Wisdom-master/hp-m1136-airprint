//! HP ZjStream (ZJS) & PJL codec and stream inspector.
//!
//! Designed around an explicit `M1136Profile` so that once a real Windows
//! USBPcap capture (`sample.bin`) is inspected with `m1136-airprint inspect`,
//! any header/endianness/PJL differences can be updated cleanly in one place.

use crate::jbig::{encode_jbig1, parse_bih, JbigBih};
use crate::raster::MonoBitmap;
use crate::{ProtocolError, Result};

/// Byte order of the ZjStream payload (indicated by the 4-byte stream magic).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endianness {
    /// `JZJZ` — big-endian (most HP LaserJet Pro ZjStream models).
    Big,
    /// `ZJZJ` — little-endian.
    Little,
}

impl Endianness {
    pub fn magic(self) -> &'static [u8; 4] {
        match self {
            Endianness::Big => b"JZJZ",
            Endianness::Little => b"ZJZJ",
        }
    }

    pub fn from_magic(m: &[u8]) -> Option<Self> {
        match m {
            b"JZJZ" => Some(Endianness::Big),
            b"ZJZJ" => Some(Endianness::Little),
            _ => None,
        }
    }

    #[inline]
    fn put_u16(self, out: &mut Vec<u8>, v: u16) {
        match self {
            Endianness::Big => out.extend_from_slice(&v.to_be_bytes()),
            Endianness::Little => out.extend_from_slice(&v.to_le_bytes()),
        }
    }

    #[inline]
    fn put_u32(self, out: &mut Vec<u8>, v: u32) {
        match self {
            Endianness::Big => out.extend_from_slice(&v.to_be_bytes()),
            Endianness::Little => out.extend_from_slice(&v.to_le_bytes()),
        }
    }

    #[inline]
    fn get_u16(self, b: &[u8]) -> u16 {
        match self {
            Endianness::Big => u16::from_be_bytes([b[0], b[1]]),
            Endianness::Little => u16::from_le_bytes([b[0], b[1]]),
        }
    }

    #[inline]
    fn get_u32(self, b: &[u8]) -> u32 {
        match self {
            Endianness::Big => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
            Endianness::Little => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        }
    }
}

// ZjStream Chunk Types (ZJT_*)
pub const ZJT_START_DOC: u32 = 0x00;
pub const ZJT_END_DOC: u32 = 0x01;
pub const ZJT_START_PAGE: u32 = 0x02;
pub const ZJT_END_PAGE: u32 = 0x03;
pub const ZJT_JBIG_BIH: u32 = 0x04;
pub const ZJT_JBIG_BID: u32 = 0x05;
pub const ZJT_END_JBIG: u32 = 0x06;
pub const ZJT_SIGNATURE: u32 = 0x07;
pub const ZJT_RAW_IMAGE: u32 = 0x08;
pub const ZJT_START_PLANE: u32 = 0x09;
pub const ZJT_END_PLANE: u32 = 0x0A;

// ZjStream Item Tags (ZJI_*)
pub const ZJI_PAGECOUNT: u16 = 0x00;
pub const ZJI_DMCOLLATE: u16 = 0x01;
pub const ZJI_DMDUPLEX: u16 = 0x02;

pub const ZJI_DMPAPER: u16 = 0x03;
pub const ZJI_DMCOPIES: u16 = 0x04;
pub const ZJI_DMDEFAULTSOURCE: u16 = 0x05;
pub const ZJI_DMMEDIATYPE: u16 = 0x06;
pub const ZJI_NBIE: u16 = 0x07;
pub const ZJI_RESOLUTION_X: u16 = 0x08;
pub const ZJI_RESOLUTION_Y: u16 = 0x09;
pub const ZJI_OFFSET_X: u16 = 0x0A;
pub const ZJI_OFFSET_Y: u16 = 0x0B;
pub const ZJI_RASTER_X: u16 = 0x0C;
pub const ZJI_RASTER_Y: u16 = 0x0D;

pub const ZJI_VIDEO_BPP: u16 = 0x10;
pub const ZJI_VIDEO_X: u16 = 0x11;
pub const ZJI_VIDEO_Y: u16 = 0x12;

pub const ZJI_ECONOMODE: u16 = 0x13;
pub const ZJI_DMDITHER: u16 = 0x16;
pub const ZJI_BITMAP_TYPE: u16 = 0x1D;
pub const ZJI_MINOLTA_PAGE_NUMBER: u16 = 0x20;
pub const ZJI_MINOLTA_CUSTOM_X: u16 = 0x21;
pub const ZJI_MINOLTA_CUSTOM_Y: u16 = 0x22;

// ZjStream Item Types (ZJIT_*)
pub const ZJIT_UINT32: u8 = 0x01;
pub const ZJIT_INT32: u8 = 0x02;
pub const ZJIT_STRING: u8 = 0x03;
pub const ZJIT_BYTELUT: u8 = 0x04;

// Standard DMPAPER codes (Windows DEVMODE compatible)
pub const DMPAPER_LETTER: u32 = 1;
pub const DMPAPER_A4: u32 = 9;

/// Configurable protocol profile for HP LaserJet Pro M1136 / M1136P.
#[derive(Debug, Clone)]
pub struct M1136Profile {
    pub endianness: Endianness,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub media_code: u32,
    pub media_type: u32,
    pub copies: u32,
    pub dither_mode: u32,
    pub econo_mode: u32,
    pub stripe_lines: u32,
    pub pad_width_multiple: u32,
    pub include_pjl: bool,
    pub pjl_header: Vec<u8>,
    pub pjl_footer: Vec<u8>,
}

impl Default for M1136Profile {
    fn default() -> Self {
        Self {
            endianness: Endianness::Big,
            dpi_x: 600,
            dpi_y: 600,
            media_code: DMPAPER_A4,
            media_type: 1, // Plain
            copies: 1,
            dither_mode: 1,
            econo_mode: 0,
            stripe_lines: 128,
            pad_width_multiple: 128,
            include_pjl: false,
            pjl_header: b"\x1b%-12345X@PJL JOB\r\n\
@PJL SET STRINGCODESET=UTF8\r\n\
@PJL SET RESOLUTION=600\r\n\
@PJL SET BITSPERPIXEL=1\r\n\
@PJL SET ECONOMODE=OFF\r\n\
@PJL SET RET=OFF\r\n\
@PJL SET COPIES=1\r\n\
@PJL ENTER LANGUAGE=ZJS\r\n"
                .to_vec(),
            pjl_footer: b"\x1b%-12345X@PJL EOJ\r\n\x1b%-12345X".to_vec(),
        }
    }
}

fn push_item_u32(buf: &mut Vec<u8>, endian: Endianness, item_id: u16, value: u32) {
    // ZjStream item layout (12 bytes total for UINT32):
    //   u32 size (total item size = 12)
    //   u16 item_id
    //   u8  item_type (ZJIT_UINT32 = 1)
    //   u8  param (0)
    //   u32 value
    endian.put_u32(buf, 12);
    endian.put_u16(buf, item_id);
    buf.push(ZJIT_UINT32);
    buf.push(0);
    endian.put_u32(buf, value);
}

fn write_chunk(
    buf: &mut Vec<u8>,
    endian: Endianness,
    chunk_type: u32,
    items: u32,
    payload: &[u8],
) -> Result<()> {
    // ZjStream chunk header (16 bytes):
    //   u32 size (16 + payload.len())
    //   u32 type (ZJT_*)
    //   u32 items (item count)
    //   u16 reserved (0)
    //   u16 signature (0x5A5A = 'ZZ')
    let total_usize = payload
        .len()
        .checked_add(16)
        .ok_or_else(|| ProtocolError::InvalidDimensions("ZjStream chunk size overflow".into()))?;
    let total_size = u32::try_from(total_usize)
        .map_err(|_| ProtocolError::InvalidDimensions("ZjStream chunk exceeds u32 max".into()))?;
    let reserved: u16 = if items > 0 {
        u16::try_from(payload.len()).unwrap_or(0)
    } else {
        0
    };
    endian.put_u32(buf, total_size);
    endian.put_u32(buf, chunk_type);
    endian.put_u32(buf, items);
    endian.put_u16(buf, reserved);
    endian.put_u16(buf, 0x5A5A);
    buf.extend_from_slice(payload);
    Ok(())
}

/// Encodes one or more monochrome bitmaps into a complete PJL + ZjStream document.
pub fn encode_document(pages: &[MonoBitmap], profile: &M1136Profile) -> Result<Vec<u8>> {
    if pages.is_empty() {
        return Err(ProtocolError::InvalidZjs(
            "cannot encode document with zero pages".into(),
        ));
    }

    let endian = profile.endianness;
    let mut out = Vec::new();

    if profile.include_pjl {
        out.extend_from_slice(&profile.pjl_header);
    }

    // Stream magic (4 bytes)
    out.extend_from_slice(endian.magic());

    // ZJT_START_DOC (matches real HP M1136 sample.bin: 2 items)
    let mut doc_items = Vec::new();
    push_item_u32(&mut doc_items, endian, ZJI_DMCOLLATE, 0);
    push_item_u32(&mut doc_items, endian, ZJI_DMDUPLEX, 1); // simplex
    write_chunk(&mut out, endian, ZJT_START_DOC, 2, &doc_items)?;

    for page in pages {
        let bmp = page.padded_to_width_multiple(profile.pad_width_multiple)?;
        let jbig = encode_jbig1(bmp.as_bytes(), bmp.width(), bmp.height(), profile.stripe_lines)?;

        // ZJT_START_PAGE (matches real HP M1136 sample.bin: 13 items in official order)
        let safe_copies = profile.copies.clamp(1, 99);
        let mut page_items = Vec::new();
        push_item_u32(&mut page_items, endian, ZJI_DMCOPIES, safe_copies);
        push_item_u32(&mut page_items, endian, ZJI_DMMEDIATYPE, profile.media_type);
        push_item_u32(&mut page_items, endian, ZJI_DMPAPER, profile.media_code);
        push_item_u32(&mut page_items, endian, ZJI_NBIE, 1);
        push_item_u32(&mut page_items, endian, ZJI_RASTER_X, bmp.width());
        push_item_u32(&mut page_items, endian, ZJI_RASTER_Y, bmp.height());
        push_item_u32(&mut page_items, endian, ZJI_RESOLUTION_X, profile.dpi_x);
        push_item_u32(&mut page_items, endian, ZJI_RESOLUTION_Y, profile.dpi_y);
        push_item_u32(&mut page_items, endian, ZJI_DMDITHER, profile.dither_mode);
        push_item_u32(&mut page_items, endian, ZJI_DMDEFAULTSOURCE, 7); // auto
        push_item_u32(&mut page_items, endian, ZJI_VIDEO_X, bmp.width());
        push_item_u32(&mut page_items, endian, ZJI_VIDEO_Y, bmp.height());
        push_item_u32(&mut page_items, endian, ZJI_VIDEO_BPP, 1);
        write_chunk(&mut out, endian, ZJT_START_PAGE, 13, &page_items)?;

        // ZJT_JBIG_BIH (20-byte JBIG1 header)
        write_chunk(&mut out, endian, ZJT_JBIG_BIH, 0, &jbig.bih)?;

        // ZJT_JBIG_BID (one or more compressed data chunks, max 65536 bytes each)
        for bid in &jbig.bids {
            write_chunk(&mut out, endian, ZJT_JBIG_BID, 0, bid)?;
        }

        // ZJT_END_JBIG & ZJT_END_PAGE
        write_chunk(&mut out, endian, ZJT_END_JBIG, 0, &[])?;
        write_chunk(&mut out, endian, ZJT_END_PAGE, 0, &[])?;
    }

    // ZJT_END_DOC
    write_chunk(&mut out, endian, ZJT_END_DOC, 0, &[])?;

    if profile.include_pjl {
        out.extend_from_slice(&profile.pjl_footer);
    }

    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemValue {
    U32(u32),
    I32(i32),
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedItem {
    pub id: u16,
    pub item_type: u8,
    pub param: u8,
    pub value: ItemValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedChunk {
    pub offset: usize,
    pub size: u32,
    pub chunk_type: u32,
    pub item_count: u32,
    pub signature: u16,
    pub items: Vec<DecodedItem>,
    pub jbig_bih: Option<JbigBih>,
    pub payload_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedStream {
    pub pjl_header: Vec<u8>,
    pub endianness: Endianness,
    pub chunks: Vec<DecodedChunk>,
    pub pjl_footer: Vec<u8>,
}

pub fn chunk_type_name(t: u32) -> &'static str {
    match t {
        ZJT_START_DOC => "ZJT_START_DOC",
        ZJT_END_DOC => "ZJT_END_DOC",
        ZJT_START_PAGE => "ZJT_START_PAGE",
        ZJT_END_PAGE => "ZJT_END_PAGE",
        ZJT_JBIG_BIH => "ZJT_JBIG_BIH",
        ZJT_JBIG_BID => "ZJT_JBIG_BID",
        ZJT_END_JBIG => "ZJT_END_JBIG",
        ZJT_SIGNATURE => "ZJT_SIGNATURE",
        ZJT_RAW_IMAGE => "ZJT_RAW_IMAGE",
        ZJT_START_PLANE => "ZJT_START_PLANE",
        ZJT_END_PLANE => "ZJT_END_PLANE",
        _ => "ZJT_UNKNOWN",
    }
}

pub fn item_id_name(id: u16) -> &'static str {
    match id {
        ZJI_PAGECOUNT => "ZJI_PAGECOUNT",
        ZJI_DMCOLLATE => "ZJI_DMCOLLATE",
        ZJI_DMDUPLEX => "ZJI_DMDUPLEX",
        ZJI_DMPAPER => "ZJI_DMPAPER",
        ZJI_DMCOPIES => "ZJI_DMCOPIES",
        ZJI_DMDEFAULTSOURCE => "ZJI_DMDEFAULTSOURCE",
        ZJI_DMMEDIATYPE => "ZJI_DMMEDIATYPE",
        ZJI_NBIE => "ZJI_NBIE",
        ZJI_RESOLUTION_X => "ZJI_RESOLUTION_X",
        ZJI_RESOLUTION_Y => "ZJI_RESOLUTION_Y",
        ZJI_OFFSET_X => "ZJI_OFFSET_X",
        ZJI_OFFSET_Y => "ZJI_OFFSET_Y",
        ZJI_RASTER_X => "ZJI_RASTER_X",
        ZJI_RASTER_Y => "ZJI_RASTER_Y",
        ZJI_VIDEO_BPP => "ZJI_VIDEO_BPP",
        ZJI_VIDEO_X => "ZJI_VIDEO_X",
        ZJI_VIDEO_Y => "ZJI_VIDEO_Y",
        ZJI_ECONOMODE => "ZJI_ECONOMODE",
        ZJI_DMDITHER => "ZJI_DMDITHER",
        ZJI_BITMAP_TYPE => "ZJI_BITMAP_TYPE",
        _ => "ZJI_UNKNOWN",
    }
}

/// Decodes a raw PJL + ZjStream capture or encoded job into structured chunks.
pub fn decode_stream(data: &[u8]) -> Result<DecodedStream> {
    // If `@PJL ENTER LANGUAGE=ZJS` is present, start searching for JZJZ/ZJZJ after it
    // so PJL comments containing those bytes cannot confuse stream framing.
    let pjl_marker = b"@PJL ENTER LANGUAGE=ZJS";
    let search_start = data
        .windows(pjl_marker.len())
        .position(|w| w == pjl_marker)
        .map(|p| p + pjl_marker.len())
        .unwrap_or(0);

    let magic_rel = data[search_start..]
        .windows(4)
        .position(|w| w == b"JZJZ" || w == b"ZJZJ")
        .ok_or_else(|| ProtocolError::InvalidZjs("no JZJZ/ZJZJ magic found in stream".into()))?;
    let magic_pos = search_start + magic_rel;

    let pjl_header = data[..magic_pos].to_vec();
    let endianness = Endianness::from_magic(&data[magic_pos..magic_pos + 4]).unwrap();

    let mut pos = magic_pos + 4;
    let mut chunks = Vec::new();
    let mut pjl_footer = Vec::new();

    while pos < data.len() {
        // Check for PJL trailer starting with ESC %-12345X
        if data[pos..].starts_with(b"\x1b%-12345X") {
            pjl_footer = data[pos..].to_vec();
            break;
        }
        if data.len() - pos < 16 {
            return Err(ProtocolError::InvalidZjs(format!(
                "truncated chunk header at offset {pos} ({} bytes left)",
                data.len() - pos
            )));
        }

        let offset = pos;
        let size = endianness.get_u32(&data[pos..pos + 4]);
        let chunk_type = endianness.get_u32(&data[pos + 4..pos + 8]);
        let item_count = endianness.get_u32(&data[pos + 8..pos + 12]);
        let signature = endianness.get_u16(&data[pos + 14..pos + 16]);

        if signature != 0x5A5A {
            return Err(ProtocolError::InvalidZjs(format!(
                "invalid chunk signature 0x{signature:04x} at offset {offset} (expected 0x5a5a)"
            )));
        }
        if size < 16 {
            return Err(ProtocolError::InvalidZjs(format!(
                "invalid chunk size {size} at offset {offset}"
            )));
        }
        let end = pos
            .checked_add(size as usize)
            .ok_or_else(|| ProtocolError::InvalidZjs("chunk size overflow".into()))?;
        if end > data.len() {
            return Err(ProtocolError::InvalidZjs(format!(
                "truncated chunk payload at offset {offset}: need {size} bytes, got {}",
                data.len() - pos
            )));
        }

        let payload = &data[pos + 16..end];
        let mut items = Vec::new();
        let mut jbig_bih = None;

        if item_count > 0 {
            let mut ipos = 0usize;
            for idx in 0..item_count {
                if payload.len() - ipos < 8 {
                    return Err(ProtocolError::InvalidZjs(format!(
                        "truncated item {idx} header in chunk at offset {offset}"
                    )));
                }
                let isize = endianness.get_u32(&payload[ipos..ipos + 4]) as usize;
                let id = endianness.get_u16(&payload[ipos + 4..ipos + 6]);
                let item_type = payload[ipos + 6];
                let param = payload[ipos + 7];
                let item_end = ipos.checked_add(isize).ok_or_else(|| {
                    ProtocolError::InvalidZjs(format!(
                        "item {idx} size overflow in chunk at offset {offset}"
                    ))
                })?;
                if isize < 8 || item_end > payload.len() {
                    return Err(ProtocolError::InvalidZjs(format!(
                        "invalid item {idx} size {isize} in chunk at offset {offset}"
                    )));
                }
                let vbytes = &payload[ipos + 8..item_end];
                let value = match (item_type, vbytes.len()) {
                    (ZJIT_UINT32, 4) => ItemValue::U32(endianness.get_u32(vbytes)),
                    (ZJIT_INT32, 4) => ItemValue::I32(endianness.get_u32(vbytes) as i32),
                    _ => ItemValue::Bytes(vbytes.to_vec()),
                };
                items.push(DecodedItem {
                    id,
                    item_type,
                    param,
                    value,
                });
                ipos = item_end;
            }
        } else if chunk_type == ZJT_JBIG_BIH && payload.len() >= 20 {
            jbig_bih = parse_bih(&payload[..20]).ok();
        }

        chunks.push(DecodedChunk {
            offset,
            size,
            chunk_type,
            item_count,
            signature,
            items,
            jbig_bih,
            payload_len: payload.len(),
        });

        pos = end;
        if chunk_type == ZJT_END_DOC && pos < data.len() {
            pjl_footer = data[pos..].to_vec();
            break;
        }
    }

    Ok(DecodedStream {
        pjl_header,
        endianness,
        chunks,
        pjl_footer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zjs_encode_decode_roundtrip() {
        let mut bmp = MonoBitmap::new_white(64, 32, 600, 600).unwrap();
        for y in 4..28 {
            for x in 8..56 {
                if (x + y) % 3 == 0 {
                    bmp.set_pixel(x, y, true);
                }
            }
        }

        // Default M1136P profile matches real sample.bin (raw ZjStream, no PJL)
        let profile = M1136Profile::default();
        let encoded = encode_document(&[bmp.clone()], &profile).unwrap();
        let decoded = decode_stream(&encoded).unwrap();

        assert_eq!(decoded.endianness, Endianness::Big);
        assert!(decoded.pjl_header.is_empty());
        assert!(decoded.pjl_footer.is_empty());

        let types: Vec<u32> = decoded.chunks.iter().map(|c| c.chunk_type).collect();
        assert_eq!(types[0], ZJT_START_DOC);
        assert_eq!(types[1], ZJT_START_PAGE);
        assert_eq!(types[2], ZJT_JBIG_BIH);
        assert!(types.contains(&ZJT_JBIG_BID));
        assert_eq!(types[types.len() - 3], ZJT_END_JBIG);
        assert_eq!(types[types.len() - 2], ZJT_END_PAGE);
        assert_eq!(types[types.len() - 1], ZJT_END_DOC);

        let bih = decoded.chunks[2].jbig_bih.as_ref().expect("parsed BIH");
        assert_eq!(bih.xd, 128); // padded to multiple of 128
        assert_eq!(bih.yd, 32);
        assert_eq!(bih.order, 0x03);
        assert_eq!(bih.options, 0x5c);

        // Also verify optional PJL wrapper still works when enabled
        let mut pjl_profile = profile;
        pjl_profile.include_pjl = true;
        let encoded_pjl = encode_document(&[bmp], &pjl_profile).unwrap();
        let decoded_pjl = decode_stream(&encoded_pjl).unwrap();
        assert!(String::from_utf8_lossy(&decoded_pjl.pjl_header).contains("@PJL ENTER LANGUAGE=ZJS"));
        assert!(String::from_utf8_lossy(&decoded_pjl.pjl_footer).contains("@PJL EOJ"));
    }
}
