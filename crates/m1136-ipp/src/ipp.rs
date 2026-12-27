//! Minimal, strict IPP 2.0 wire parser and encoder (RFC 8010 / RFC 8011).

use crate::{IppError, Result};

pub const MAX_IPP_ATTRS: usize = 1024;
pub const MAX_COPIES: u32 = 99;

// Operation IDs
pub const OP_PRINT_JOB: u16 = 0x0002;
pub const OP_VALIDATE_JOB: u16 = 0x0004;
pub const OP_CREATE_JOB: u16 = 0x0005;
pub const OP_SEND_DOCUMENT: u16 = 0x0006;
pub const OP_CANCEL_JOB: u16 = 0x0008;
pub const OP_GET_JOB_ATTRIBUTES: u16 = 0x0009;
pub const OP_GET_JOBS: u16 = 0x000A;
pub const OP_GET_PRINTER_ATTRIBUTES: u16 = 0x000B;

// Status codes
pub const STATUS_OK: u16 = 0x0000;
pub const STATUS_CLIENT_ERROR_BAD_REQUEST: u16 = 0x0400;
pub const STATUS_CLIENT_ERROR_NOT_FOUND: u16 = 0x0406;
pub const STATUS_CLIENT_ERROR_DOC_FORMAT_NOT_SUPPORTED: u16 = 0x040A;
pub const STATUS_SERVER_ERROR_INTERNAL: u16 = 0x0500;
pub const STATUS_SERVER_ERROR_OP_NOT_SUPPORTED: u16 = 0x0501;

// Delimiter tags
pub const TAG_OPERATION_ATTRS: u8 = 0x01;
pub const TAG_JOB_ATTRS: u8 = 0x02;
pub const TAG_END_ATTRS: u8 = 0x03;
pub const TAG_PRINTER_ATTRS: u8 = 0x04;

// Value tags
pub const TAG_INTEGER: u8 = 0x21;
pub const TAG_BOOLEAN: u8 = 0x22;
pub const TAG_ENUM: u8 = 0x23;
pub const TAG_OCTET_STRING: u8 = 0x30;
pub const TAG_RESOLUTION: u8 = 0x32;
pub const TAG_TEXT_NO_LANG: u8 = 0x41;
pub const TAG_NAME_NO_LANG: u8 = 0x42;
pub const TAG_KEYWORD: u8 = 0x44;
pub const TAG_URI: u8 = 0x45;
pub const TAG_CHARSET: u8 = 0x47;
pub const TAG_NATURAL_LANGUAGE: u8 = 0x48;
pub const TAG_MIME_MEDIA_TYPE: u8 = 0x49;

#[derive(Debug, Clone)]
pub struct IppRequest {
    pub version_major: u8,
    pub version_minor: u8,
    pub operation_id: u16,
    pub request_id: u32,
    pub document_format: Option<String>,
    pub job_name: Option<String>,
    pub job_id: Option<u32>,
    pub copies: Option<u32>,
    pub payload: Vec<u8>,
}

impl IppRequest {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 8 {
            return Err(IppError::InvalidMessage("IPP message shorter than 8 bytes".into()));
        }
        let version_major = data[0];
        let version_minor = data[1];
        let operation_id = u16::from_be_bytes([data[2], data[3]]);
        let request_id = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);

        let mut pos = 8usize;
        let mut document_format = None;
        let mut job_name = None;
        let mut job_id = None;
        let mut copies = None;
        let mut current_name = String::new();
        let mut saw_end_tag = false;
        let mut attr_count = 0usize;

        while pos < data.len() {
            let tag = data[pos];
            pos += 1;

            if tag == TAG_END_ATTRS {
                saw_end_tag = true;
                break;
            }
            // Group delimiter tags (0x01, 0x02, 0x04, 0x05)
            if tag <= 0x0F {
                current_name.clear();
                continue;
            }
            attr_count += 1;
            if attr_count > MAX_IPP_ATTRS {
                return Err(IppError::InvalidMessage(format!(
                    "too many IPP attributes (max {MAX_IPP_ATTRS})"
                )));
            }
            let name_len_end = pos
                .checked_add(2)
                .ok_or_else(|| IppError::InvalidMessage("offset overflow".into()))?;
            if name_len_end > data.len() {
                return Err(IppError::InvalidMessage("truncated attribute name length".into()));
            }
            let name_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            pos = name_len_end;
            let name_end = pos
                .checked_add(name_len)
                .ok_or_else(|| IppError::InvalidMessage("attribute name length overflow".into()))?;
            if name_end > data.len() {
                return Err(IppError::InvalidMessage("truncated attribute name".into()));
            }
            if name_len > 0 {
                current_name = String::from_utf8_lossy(&data[pos..name_end]).into_owned();
            }
            pos = name_end;

            let val_len_end = pos
                .checked_add(2)
                .ok_or_else(|| IppError::InvalidMessage("offset overflow".into()))?;
            if val_len_end > data.len() {
                return Err(IppError::InvalidMessage("truncated attribute value length".into()));
            }
            let val_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            pos = val_len_end;
            let val_end = pos
                .checked_add(val_len)
                .ok_or_else(|| IppError::InvalidMessage("attribute value length overflow".into()))?;
            if val_end > data.len() {
                return Err(IppError::InvalidMessage("truncated attribute value".into()));
            }
            let val = &data[pos..val_end];
            pos = val_end;

            match current_name.as_str() {
                "document-format" => {
                    document_format = Some(String::from_utf8_lossy(val).into_owned());
                }
                "job-name" => {
                    job_name = Some(String::from_utf8_lossy(val).into_owned());
                }
                "job-id" if val.len() == 4 => {
                    let v = i32::from_be_bytes([val[0], val[1], val[2], val[3]]);
                    if v > 0 {
                        job_id = Some(v as u32);
                    }
                }
                "copies" if val.len() == 4 => {
                    let v = i32::from_be_bytes([val[0], val[1], val[2], val[3]]);
                    if v > 0 {
                        copies = Some((v as u32).clamp(1, MAX_COPIES));
                    }
                }
                _ => {}
            }
        }

        if !saw_end_tag {
            return Err(IppError::InvalidMessage(
                "missing end-of-attributes tag (0x03)".into(),
            ));
        }

        let payload = if pos < data.len() {
            data[pos..].to_vec()
        } else {
            Vec::new()
        };

        Ok(Self {
            version_major,
            version_minor,
            operation_id,
            request_id,
            document_format,
            job_name,
            job_id,
            copies,
            payload,
        })
    }
}

/// Fluent builder for IPP 2.0 binary responses.
pub struct IppResponseBuilder {
    buf: Vec<u8>,
}

impl IppResponseBuilder {
    pub fn new(version_major: u8, version_minor: u8, status: u16, request_id: u32) -> Self {
        let mut buf = Vec::with_capacity(512);
        buf.push(version_major);
        buf.push(version_minor);
        buf.extend_from_slice(&status.to_be_bytes());
        buf.extend_from_slice(&request_id.to_be_bytes());
        // Operation attributes group (required first)
        buf.push(TAG_OPERATION_ATTRS);
        let mut b = Self { buf };
        b.attr_str(TAG_CHARSET, "attributes-charset", "utf-8");
        b.attr_str(TAG_NATURAL_LANGUAGE, "attributes-natural-language", "en");
        b
    }

    pub fn begin_group(&mut self, tag: u8) -> &mut Self {
        self.buf.push(tag);
        self
    }

    pub fn attr_str(&mut self, tag: u8, name: &str, value: &str) -> &mut Self {
        let safe_name = truncate_utf8(name, u16::MAX as usize);
        let safe_val = truncate_utf8(value, u16::MAX as usize);
        self.attr_raw(tag, safe_name, safe_val.as_bytes())
    }

    pub fn attr_str_multi(&mut self, tag: u8, name: &str, values: &[&str]) -> &mut Self {
        for (i, v) in values.iter().enumerate() {
            let n = if i == 0 { name } else { "" };
            self.attr_raw(tag, n, v.as_bytes());
        }
        self
    }

    pub fn attr_i32(&mut self, tag: u8, name: &str, value: i32) -> &mut Self {
        self.attr_raw(tag, name, &value.to_be_bytes())
    }

    pub fn attr_i32_multi(&mut self, tag: u8, name: &str, values: &[i32]) -> &mut Self {
        for (i, v) in values.iter().enumerate() {
            let n = if i == 0 { name } else { "" };
            self.attr_raw(tag, n, &v.to_be_bytes());
        }
        self
    }

    pub fn attr_bool(&mut self, name: &str, value: bool) -> &mut Self {
        self.attr_raw(TAG_BOOLEAN, name, &[u8::from(value)])
    }

    pub fn attr_resolution(&mut self, name: &str, x_dpi: i32, y_dpi: i32) -> &mut Self {
        let mut v = [0u8; 9];
        v[0..4].copy_from_slice(&x_dpi.to_be_bytes());
        v[4..8].copy_from_slice(&y_dpi.to_be_bytes());
        v[8] = 3; // dots per inch
        self.attr_raw(TAG_RESOLUTION, name, &v)
    }

    pub fn attr_raw(&mut self, tag: u8, name: &str, value: &[u8]) -> &mut Self {
        let name_bytes = &name.as_bytes()[..name.len().min(u16::MAX as usize)];
        let val_bytes = &value[..value.len().min(u16::MAX as usize)];
        self.buf.push(tag);
        self.buf.extend_from_slice(&(name_bytes.len() as u16).to_be_bytes());
        self.buf.extend_from_slice(name_bytes);
        self.buf.extend_from_slice(&(val_bytes.len() as u16).to_be_bytes());
        self.buf.extend_from_slice(val_bytes);
        self
    }

    pub fn finish(&mut self) -> Vec<u8> {
        self.buf.push(TAG_END_ATTRS);
        std::mem::take(&mut self.buf)
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
