//! Safe Rust wrapper around statically linked JBIG-KIT (via `vendor/jbig_shim.c`).

use crate::raster::{MAX_PAGE_BYTES, MAX_PAGE_HEIGHT, MAX_PAGE_WIDTH};
use crate::{ProtocolError, Result};
use std::ffi::c_void;

/// Maximum JBIG BID chunk size emitted in ZjStream (matches `foo2zjs`).
pub const MAX_BID_CHUNK_SIZE: usize = 65_536;

/// Parsed 20-byte JBIG1 Bi-level Image Header (BIH).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JbigBih {
    pub dl: u8,
    pub d: u8,
    pub p: u8,
    pub xd: u32,
    pub yd: u32,
    pub l0: u32,
    pub mx: u8,
    pub my: u8,
    pub order: u8,
    pub options: u8,
}

/// JBIG1 encoded page split into the 20-byte BIH header and chunked BID payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JbigEncoded {
    pub bih: [u8; 20],
    pub bids: Vec<Vec<u8>>,
}

/// Parses a 20-byte JBIG1 BIH header.
pub fn parse_bih(data: &[u8]) -> Result<JbigBih> {
    if data.len() < 20 {
        return Err(ProtocolError::JbigError(format!(
            "BIH too short: need 20 bytes, got {}",
            data.len()
        )));
    }
    Ok(JbigBih {
        dl: data[0],
        d: data[1],
        p: data[2],
        xd: u32::from_be_bytes([data[4], data[5], data[6], data[7]]),
        yd: u32::from_be_bytes([data[8], data[9], data[10], data[11]]),
        l0: u32::from_be_bytes([data[12], data[13], data[14], data[15]]),
        mx: data[16],
        my: data[17],
        order: data[18],
        options: data[19],
    })
}

extern "C" {
    fn m1136_jbig_encode_mono(
        bitmap: *const u8,
        width: std::os::raw::c_ulong,
        height: std::os::raw::c_ulong,
        stripe_lines: std::os::raw::c_ulong,
        cb: extern "C" fn(*const u8, usize, *mut c_void),
        user_ctx: *mut c_void,
    ) -> std::os::raw::c_int;
}

struct CallbackState {
    out: Vec<u8>,
    failed: bool,
    max_bytes: usize,
}

extern "C" fn collect_bytes(data: *const u8, len: usize, user_ctx: *mut c_void) {
    if data.is_null() || user_ctx.is_null() || len == 0 {
        return;
    }
    // SAFETY: `user_ctx` points to our stack-local `CallbackState` for the duration of
    // `m1136_jbig_encode_mono`, and `data` is valid for `len` bytes during callback.
    // We use `try_reserve` and never panic across the extern "C" boundary.
    unsafe {
        let state = &mut *(user_ctx as *mut CallbackState);
        if state.failed {
            return;
        }
        let new_len = match state.out.len().checked_add(len) {
            Some(n) if n <= state.max_bytes => n,
            _ => {
                state.failed = true;
                return;
            }
        };
        let _ = new_len;
        if state.out.try_reserve(len).is_err() {
            state.failed = true;
            return;
        }
        let slice = std::slice::from_raw_parts(data, len);
        state.out.extend_from_slice(slice);
    }
}

/// Compresses a packed 1-bit MSB-first monochrome bitmap using JBIG1.
pub fn encode_jbig1(
    bitmap: &[u8],
    width: u32,
    height: u32,
    stripe_lines: u32,
) -> Result<JbigEncoded> {
    if width == 0 || height == 0 {
        return Err(ProtocolError::InvalidDimensions(
            "JBIG1 width and height must be > 0".into(),
        ));
    }
    if width > MAX_PAGE_WIDTH || height > MAX_PAGE_HEIGHT {
        return Err(ProtocolError::InvalidDimensions(format!(
            "JBIG1 dimensions {width}x{height} exceed safety limit {MAX_PAGE_WIDTH}x{MAX_PAGE_HEIGHT}"
        )));
    }
    let expected = (width.div_ceil(8) as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| ProtocolError::InvalidDimensions("JBIG1 bitmap size overflow".into()))?;
    if expected > MAX_PAGE_BYTES {
        return Err(ProtocolError::InvalidDimensions(format!(
            "JBIG1 bitmap size {expected} exceeds safety limit {MAX_PAGE_BYTES}"
        )));
    }
    if bitmap.len() < expected {
        return Err(ProtocolError::InvalidDimensions(format!(
            "JBIG1 bitmap buffer too small: need {expected} bytes, got {}",
            bitmap.len()
        )));
    }
    let l0 = if stripe_lines == 0 { 128 } else { stripe_lines };

    let mut state = CallbackState {
        out: Vec::new(),
        failed: false,
        max_bytes: MAX_PAGE_BYTES,
    };
    let rc = unsafe {
        m1136_jbig_encode_mono(
            bitmap.as_ptr(),
            width as std::os::raw::c_ulong,
            height as std::os::raw::c_ulong,
            l0 as std::os::raw::c_ulong,
            collect_bytes,
            (&mut state as *mut CallbackState) as *mut c_void,
        )
    };
    if rc != 0 {
        return Err(ProtocolError::JbigError(format!(
            "jbigkit encoder returned error code {rc}"
        )));
    }
    if state.failed {
        return Err(ProtocolError::JbigError(
            "JBIG1 output allocation failed or exceeded safety limit".into(),
        ));
    }
    let bie = state.out;
    if bie.len() < 20 {
        return Err(ProtocolError::JbigError(format!(
            "JBIG1 output shorter than 20-byte BIH ({} bytes)",
            bie.len()
        )));
    }

    let mut bih = [0u8; 20];
    bih.copy_from_slice(&bie[..20]);

    let bids = bie[20..]
        .chunks(MAX_BID_CHUNK_SIZE)
        .map(|c| c.to_vec())
        .collect();

    Ok(JbigEncoded { bih, bids })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::MonoBitmap;

    #[test]
    fn jbig1_encodes_valid_bih_and_bid() {
        let mut bmp = MonoBitmap::new_white(128, 64, 600, 600).unwrap();
        for x in 10..118 {
            bmp.set_pixel(x, 10, true);
            bmp.set_pixel(x, 53, true);
        }
        let enc = encode_jbig1(bmp.as_bytes(), bmp.width(), bmp.height(), 128).unwrap();
        let bih = parse_bih(&enc.bih).unwrap();
        assert_eq!(bih.xd, 128);
        assert_eq!(bih.yd, 64);
        assert_eq!(bih.p, 1);
        assert!(!enc.bids.is_empty());
        assert!(enc.bids.iter().map(|b| b.len()).sum::<usize>() > 0);
    }
}
