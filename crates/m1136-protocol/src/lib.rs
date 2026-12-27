//! HP LaserJet Pro M1136 / M1136P protocol codec, JBIG1 encoder,
//! and PWG-Raster / PBM bitmap utilities.

pub mod jbig;
pub mod raster;
pub mod zjs;

pub use jbig::{encode_jbig1, parse_bih, JbigBih, JbigEncoded};
pub use raster::{
    decode_pbm, decode_pwg_raster, encode_pbm_p4, MonoBitmap, PwgPageHeader, MAX_PAGES_PER_JOB,
    MAX_PAGE_BYTES, MAX_PAGE_HEIGHT, MAX_PAGE_WIDTH,
};
pub use zjs::{
    decode_stream, encode_document, DecodedChunk, DecodedItem, DecodedStream, Endianness,
    M1136Profile,
};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("invalid PBM data: {0}")]
    InvalidPbm(String),

    #[error("invalid PWG-Raster data: {0}")]
    InvalidPwgRaster(String),

    #[error("unsupported PWG-Raster format: {0}")]
    UnsupportedPwgFormat(String),

    #[error("JBIG1 encoding failed: {0}")]
    JbigError(String),

    #[error("invalid ZjStream data: {0}")]
    InvalidZjs(String),

    #[error("buffer overflow or invalid dimensions: {0}")]
    InvalidDimensions(String),

    #[error("unsupported document payload: {0}")]
    UnsupportedDocument(String),
}

pub type Result<T> = std::result::Result<T, ProtocolError>;

/// Unified deep entry point: detects document format, validates structure,
/// and transcodes PWG-Raster (`RaS2`), PBM (`P1`/`P4`), or validated raw ZjStream
/// into an M1136-ready PJL + ZjStream job.
pub fn transcode_document(payload: &[u8], profile: &M1136Profile) -> Result<Vec<u8>> {
    if payload.is_empty() {
        return Err(ProtocolError::UnsupportedDocument(
            "empty print document payload".into(),
        ));
    }
    if payload.starts_with(b"RaS2") {
        let pages = decode_pwg_raster(payload)?;
        encode_document(&pages, profile)
    } else if payload.starts_with(b"P4") || payload.starts_with(b"P1") {
        let bmp = decode_pbm(payload)?;
        encode_document(&[bmp], profile)
    } else if let Ok(stream) = decode_stream(payload) {
        let has_start = stream
            .chunks
            .iter()
            .any(|c| c.chunk_type == zjs::ZJT_START_DOC);
        let has_end = stream
            .chunks
            .iter()
            .any(|c| c.chunk_type == zjs::ZJT_END_DOC);
        if has_start && has_end {
            Ok(payload.to_vec())
        } else {
            Err(ProtocolError::InvalidZjs(
                "raw ZjStream missing ZJT_START_DOC or ZJT_END_DOC".into(),
            ))
        }
    } else {
        Err(ProtocolError::UnsupportedDocument(
            "expected RaS2 PWG-Raster, PBM (P1/P4), or valid ZjStream".into(),
        ))
    }
}
