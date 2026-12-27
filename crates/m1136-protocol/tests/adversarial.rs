use m1136_protocol::jbig::{encode_jbig1, parse_bih, MAX_BID_CHUNK_SIZE};
use m1136_protocol::raster::encode_pwg_raster_black1;
use m1136_protocol::zjs::{
    decode_stream, encode_document, Endianness, M1136Profile, ZJT_END_DOC, ZJT_JBIG_BID,
    ZJT_JBIG_BIH, ZJT_START_DOC,
};
use m1136_protocol::{
    decode_pbm, decode_pwg_raster, encode_pbm_p4, transcode_document, MonoBitmap, ProtocolError,
    PwgPageHeader, MAX_PAGES_PER_JOB, MAX_PAGE_HEIGHT, MAX_PAGE_WIDTH,
};

fn build_pwg(hdr: &PwgPageHeader, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + PwgPageHeader::SIZE + body.len());
    v.extend_from_slice(b"RaS2");
    v.extend_from_slice(&hdr.to_bytes());
    v.extend_from_slice(body);
    v
}

#[test]
fn bitmap_rejects_zero_and_oversized_dimensions() {
    assert!(MonoBitmap::new_white(0, 10, 600, 600).is_err());
    assert!(MonoBitmap::new_white(10, 0, 600, 600).is_err());
    assert!(MonoBitmap::new_white(MAX_PAGE_WIDTH + 1, 1, 600, 600).is_err());
    assert!(MonoBitmap::new_white(1, MAX_PAGE_HEIGHT + 1, 600, 600).is_err());
    // Valid width & height individually, but byte size exceeds MAX_PAGE_BYTES (32 MiB)
    // width=16384 -> 2048 B/line; height=20000 -> 40,960,000 B > 33,554,432 B
    let err = MonoBitmap::new_white(MAX_PAGE_WIDTH, 20_000, 600, 600).unwrap_err();
    assert!(matches!(err, ProtocolError::InvalidDimensions(_)));
}

#[test]
fn bitmap_padded_to_width_multiple_no_overflow() {
    let bmp = MonoBitmap::new_white(13, 5, 600, 600).unwrap();
    // align=0 returns unchanged clone
    assert_eq!(bmp.padded_to_width_multiple(0).unwrap().width(), 13);
    // exact multiple returns unchanged
    assert_eq!(bmp.padded_to_width_multiple(13).unwrap().width(), 13);
    // normal padding
    let padded = bmp.padded_to_width_multiple(16).unwrap();
    assert_eq!(padded.width(), 16);
    assert_eq!(padded.height(), 5);
    // near u32::MAX align must fail cleanly instead of panicking/wrapping
    let err = bmp.padded_to_width_multiple(u32::MAX).unwrap_err();
    assert!(matches!(err, ProtocolError::InvalidDimensions(_)));
}

#[test]
fn pwg_decompression_bomb_rejected_before_alloc() {
    let hdr = PwgPageHeader {
        hw_resolution_x: 600,
        hw_resolution_y: 600,
        width: 8192,
        height: 8192,
        bits_per_color: 8,
        bits_per_pixel: 8,
        bytes_per_line: 8192, // 64 MiB > MAX_PAGE_BYTES
        color_order: 0,
        color_space: PwgPageHeader::CS_SGRAY,
        num_colors: 1,
    };
    let pwg = build_pwg(&hdr, &[0, 0, 0]);
    let err = decode_pwg_raster(&pwg).unwrap_err();
    assert!(matches!(err, ProtocolError::InvalidDimensions(_)));

    // Extreme height/bpl overflow
    let hdr2 = PwgPageHeader {
        hw_resolution_x: 600,
        hw_resolution_y: 600,
        width: 100,
        height: 100,
        bits_per_color: 8,
        bits_per_pixel: 8,
        bytes_per_line: u32::MAX,
        color_order: 0,
        color_space: PwgPageHeader::CS_SGRAY,
        num_colors: 1,
    };
    let pwg2 = build_pwg(&hdr2, &[]);
    assert!(decode_pwg_raster(&pwg2).is_err());
}

#[test]
fn pwg_rejects_short_bytes_per_line_no_panic() {
    // Previously panicked at raw[y * bpl + x]
    let hdr8 = PwgPageHeader {
        hw_resolution_x: 600,
        hw_resolution_y: 600,
        width: 10,
        height: 2,
        bits_per_color: 8,
        bits_per_pixel: 8,
        bytes_per_line: 1,
        color_order: 0,
        color_space: PwgPageHeader::CS_SGRAY,
        num_colors: 1,
    };
    let pwg8 = build_pwg(&hdr8, &[1, 0, 128]);
    assert!(matches!(
        decode_pwg_raster(&pwg8),
        Err(ProtocolError::InvalidPwgRaster(_))
    ));

    // 1-bit bpl < width.div_ceil(8)
    let hdr1 = PwgPageHeader {
        hw_resolution_x: 600,
        hw_resolution_y: 600,
        width: 17,
        height: 1,
        bits_per_color: 1,
        bits_per_pixel: 1,
        bytes_per_line: 2, // needs >= 3
        color_order: 0,
        color_space: PwgPageHeader::CS_BLACK,
        num_colors: 1,
    };
    let pwg1 = build_pwg(&hdr1, &[0, 1, 0]);
    assert!(matches!(
        decode_pwg_raster(&pwg1),
        Err(ProtocolError::InvalidPwgRaster(_))
    ));
}

#[test]
fn pwg_rejects_unsupported_bpp_immediately() {
    for bpp in [0u32, 4, 16, 24, 32] {
        let hdr = PwgPageHeader {
            hw_resolution_x: 600,
            hw_resolution_y: 600,
            width: 8,
            height: 2,
            bits_per_color: bpp,
            bits_per_pixel: bpp,
            bytes_per_line: 64,
            color_order: 0,
            color_space: PwgPageHeader::CS_SRGB,
            num_colors: 3,
        };
        let pwg = build_pwg(&hdr, &[]);
        assert!(
            matches!(
                decode_pwg_raster(&pwg),
                Err(ProtocolError::UnsupportedPwgFormat(_))
            ),
            "bpp={bpp} should be rejected"
        );
    }
}

#[test]
fn pwg_rejects_too_many_pages() {
    let hdr = PwgPageHeader {
        hw_resolution_x: 600,
        hw_resolution_y: 600,
        width: 8,
        height: 1,
        bits_per_color: 1,
        bits_per_pixel: 1,
        bytes_per_line: 1,
        color_order: 0,
        color_space: PwgPageHeader::CS_BLACK,
        num_colors: 1,
    };
    let mut pwg = Vec::new();
    pwg.extend_from_slice(b"RaS2");
    for _ in 0..=MAX_PAGES_PER_JOB {
        pwg.extend_from_slice(&hdr.to_bytes());
        pwg.extend_from_slice(&[0, 0, 0xFF]);
    }
    let err = decode_pwg_raster(&pwg).unwrap_err();
    assert!(matches!(err, ProtocolError::InvalidDimensions(_)));
}

#[test]
fn pwg_large_600dpi_sgray8_sliding_window_dither() {
    // 4960 x 200 (A4 width at 600dpi): ~1 MB raw, would be ~4 MB full f32 buffer,
    // sliding window uses only ~40 KB.
    let w = 4960u32;
    let h = 200u32;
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
    // Fill with 50% gray (128) using line repeat + pixel repeat
    let mut body = Vec::new();
    body.push(199); // repeat 200 lines
    let mut remaining = w as usize;
    while remaining > 0 {
        let run = remaining.min(128);
        body.push((run - 1) as u8);
        body.push(128);
        remaining -= run;
    }
    let pwg = build_pwg(&hdr, &body);
    let pages = decode_pwg_raster(&pwg).unwrap();
    assert_eq!(pages.len(), 1);
    let bmp = &pages[0];
    let black_count: u64 = bmp
        .as_bytes()
        .iter()
        .map(|b| b.count_ones() as u64)
        .sum();
    let ratio = black_count as f64 / (w as f64 * h as f64);
    assert!(
        (0.45..=0.55).contains(&ratio),
        "50% gray should dither to ~50% black, got {ratio:.3}"
    );
}

#[test]
fn pwg_truncated_packbits_streams_fail_gracefully() {
    let hdr = PwgPageHeader {
        hw_resolution_x: 600,
        hw_resolution_y: 600,
        width: 16,
        height: 4,
        bits_per_color: 1,
        bits_per_pixel: 1,
        bytes_per_line: 2,
        color_order: 0,
        color_space: PwgPageHeader::CS_BLACK,
        num_colors: 1,
    };
    assert!(decode_pwg_raster(&build_pwg(&hdr, &[])).is_err()); // EOF at line_repeat
    assert!(decode_pwg_raster(&build_pwg(&hdr, &[0])).is_err()); // EOF at cmd
    assert!(decode_pwg_raster(&build_pwg(&hdr, &[0, 0])).is_err()); // EOF at repeat pixel
    assert!(decode_pwg_raster(&build_pwg(&hdr, &[0, 0xFF])).is_err()); // EOF at literal pixel
    assert!(decode_pwg_raster(b"NOPE").is_err());
    assert!(decode_pwg_raster(b"").is_err());
}

#[test]
fn pbm_malformed_and_edge_cases() {
    assert!(decode_pbm(b"").is_err());
    assert!(decode_pbm(b"P4\n").is_err());
    assert!(decode_pbm(b"P4\n10\n").is_err());
    assert!(decode_pbm(b"P4\n-1 5\n").is_err());
    assert!(decode_pbm(b"P4\n99999999 5\n\x00").is_err());
    assert!(decode_pbm(b"P4\n8 8\n\x00").is_err()); // truncated
    assert!(decode_pbm(b"P6\n1 1\n\x00\x00\x00").is_err()); // unsupported magic
    assert!(decode_pbm(b"P1\n4 4\n1 0 1").is_err()); // truncated P1
    assert!(decode_pbm(b"P1\n2 1\n1 X\n").is_err()); // invalid char

    // Trailing unused bits in P4 must be cleared
    let p4_dirty = b"P4\n5 1\n\xFF";
    let bmp = decode_pbm(p4_dirty).unwrap();
    assert_eq!(bmp.as_bytes(), &[0xF8]);
    let round = decode_pbm(&encode_pbm_p4(&bmp)).unwrap();
    assert_eq!(bmp, round);
}

#[test]
fn jbig1_edge_cases_and_multi_bid_chunks() {
    // 1x1 minimum bitmap
    let tiny = MonoBitmap::new_white(1, 1, 600, 600).unwrap();
    let enc = encode_jbig1(tiny.as_bytes(), tiny.width(), tiny.height(), 0).unwrap();
    let bih = parse_bih(&enc.bih).unwrap();
    assert_eq!(bih.xd, 1);
    assert_eq!(bih.yd, 1);
    assert_eq!(bih.l0, 128); // stripe_lines=0 defaults to 128

    // Non-byte-aligned 13x7
    let odd = MonoBitmap::new_white(13, 7, 600, 600).unwrap();
    assert!(encode_jbig1(odd.as_bytes(), odd.width(), odd.height(), 4).is_ok());

    // Short buffer rejected cleanly
    assert!(encode_jbig1(&[0u8; 1], 16, 16, 128).is_err());

    // Oversized dimensions rejected cleanly before C call
    assert!(encode_jbig1(&[], MAX_PAGE_WIDTH + 1, 1, 128).is_err());
    assert!(encode_jbig1(&[], 0, 10, 128).is_err());

    // High-entropy pseudo-random image producing > 64KB JBIG output (multiple BID chunks)
    let mut noisy = MonoBitmap::new_white(1024, 1024, 600, 600).unwrap();
    let mut state: u64 = 0xDEAD_BEEF_CAFE_BABE;
    for y in 0..1024u32 {
        for x in 0..1024u32 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            if (state >> 63) == 1 {
                noisy.set_pixel(x, y, true);
            }
        }
    }
    let enc_big = encode_jbig1(noisy.as_bytes(), noisy.width(), noisy.height(), 128).unwrap();
    assert!(
        enc_big.bids.len() >= 2,
        "expected >=2 BID chunks for noisy 1024x1024 image, got {}",
        enc_big.bids.len()
    );
    assert!(enc_big.bids.iter().all(|b| b.len() <= MAX_BID_CHUNK_SIZE));
    assert!(enc_big.bids.iter().map(|b| b.len()).sum::<usize>() > MAX_BID_CHUNK_SIZE);
}

#[test]
fn zjs_endianness_and_malformed_stream_checks() {
    let mut bmp = MonoBitmap::new_white(32, 16, 600, 600).unwrap();
    bmp.set_pixel(1, 1, true);

    // Little-endian roundtrip
    let mut profile = M1136Profile::default();
    profile.endianness = Endianness::Little;
    let encoded = encode_document(&[bmp.clone()], &profile).unwrap();
    let decoded = decode_stream(&encoded).unwrap();
    assert_eq!(decoded.endianness, Endianness::Little);
    assert!(decoded.chunks.iter().any(|c| c.chunk_type == ZJT_JBIG_BIH));
    assert!(decoded.chunks.iter().any(|c| c.chunk_type == ZJT_JBIG_BID));

    // PJL comment containing JZJZ must not fool decoder
    let mut tricky = b"\x1b%-12345X@PJL COMMENT JZJZ fake magic\r\n@PJL ENTER LANGUAGE=ZJS\r\n".to_vec();
    profile.include_pjl = false;
    tricky.extend_from_slice(&encode_document(&[bmp], &profile).unwrap());
    let dec_tricky = decode_stream(&tricky).unwrap();
    assert_eq!(dec_tricky.endianness, Endianness::Little);
    assert!(dec_tricky.chunks.iter().any(|c| c.chunk_type == ZJT_START_DOC));
    assert!(dec_tricky.chunks.iter().any(|c| c.chunk_type == ZJT_END_DOC));

    // Bad chunk signature (!= 0x5A5A)
    let mut bad_sig = b"JZJZ".to_vec();
    bad_sig.extend_from_slice(&16u32.to_be_bytes()); // size
    bad_sig.extend_from_slice(&0u32.to_be_bytes()); // type
    bad_sig.extend_from_slice(&0u32.to_be_bytes()); // items
    bad_sig.extend_from_slice(&0u16.to_be_bytes()); // reserved
    bad_sig.extend_from_slice(&0xBEEFu16.to_be_bytes()); // bad sig
    assert!(matches!(
        decode_stream(&bad_sig),
        Err(ProtocolError::InvalidZjs(_))
    ));

    // size < 16
    let mut tiny_chunk = b"JZJZ".to_vec();
    tiny_chunk.extend_from_slice(&8u32.to_be_bytes());
    tiny_chunk.extend_from_slice(&0u32.to_be_bytes());
    tiny_chunk.extend_from_slice(&0u32.to_be_bytes());
    tiny_chunk.extend_from_slice(&0u16.to_be_bytes());
    tiny_chunk.extend_from_slice(&0x5A5Au16.to_be_bytes());
    assert!(decode_stream(&tiny_chunk).is_err());

    // Malformed item (isize < 8)
    let mut bad_item = b"JZJZ".to_vec();
    bad_item.extend_from_slice(&24u32.to_be_bytes()); // size = 16 + 8
    bad_item.extend_from_slice(&0u32.to_be_bytes()); // type
    bad_item.extend_from_slice(&1u32.to_be_bytes()); // 1 item
    bad_item.extend_from_slice(&0u16.to_be_bytes()); // reserved
    bad_item.extend_from_slice(&0x5A5Au16.to_be_bytes()); // valid sig
    bad_item.extend_from_slice(&4u32.to_be_bytes()); // invalid isize < 8
    bad_item.extend_from_slice(&[0u8; 4]);
    assert!(decode_stream(&bad_item).is_err());
}

#[test]
fn transcode_document_validates_raw_zjs_and_rejects_junk() {
    let profile = M1136Profile::default();
    assert!(transcode_document(b"", &profile).is_err());
    // Arbitrary junk containing JZJZ MUST be rejected
    assert!(transcode_document(b"hello JZJZ random junk bytes", &profile).is_err());
    assert!(transcode_document(b"ZJZJ\x00\x00\x00\x01", &profile).is_err());

    // Valid ZjStream passes through
    let bmp = MonoBitmap::new_white(16, 16, 600, 600).unwrap();
    let valid_zjs = encode_document(&[bmp.clone()], &profile).unwrap();
    assert_eq!(transcode_document(&valid_zjs, &profile).unwrap(), valid_zjs);

    // Valid PWG-Raster and PBM transcode cleanly
    let pwg = encode_pwg_raster_black1(&bmp);
    let from_pwg = transcode_document(&pwg, &profile).unwrap();
    assert!(decode_stream(&from_pwg).is_ok());

    let pbm = encode_pbm_p4(&bmp);
    let from_pbm = transcode_document(&pbm, &profile).unwrap();
    assert!(decode_stream(&from_pbm).is_ok());
}
