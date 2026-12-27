//! Minimal IPP Everywhere / AirPrint server for HP LaserJet Pro M1136 / M1136P.

pub mod ipp;
pub mod mdns;
pub mod server;

pub use mdns::MdnsHandle;
pub use server::{build_router, AppState, MAX_HTTP_BODY_BYTES, MAX_JOB_HISTORY};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum IppError {
    #[error("invalid IPP message: {0}")]
    InvalidMessage(String),

    #[error("protocol error: {0}")]
    Protocol(#[from] m1136_protocol::ProtocolError),

    #[error("transport error: {0}")]
    Transport(#[from] m1136_usb::TransportError),

    #[error("mDNS error: {0}")]
    Mdns(String),
}

pub type Result<T> = std::result::Result<T, IppError>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipp::*;
    use m1136_protocol::raster::encode_pwg_raster_black1;
    use m1136_protocol::{decode_stream, M1136Profile, MonoBitmap};
    use m1136_usb::FileDumpTransport;
    use std::path::PathBuf;

    fn build_ipp_req(op: u16, req_id: u32, doc_format: Option<&str>, payload: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.push(2); // major
        buf.push(0); // minor
        buf.extend_from_slice(&op.to_be_bytes());
        buf.extend_from_slice(&req_id.to_be_bytes());
        buf.push(TAG_OPERATION_ATTRS);
        let add = |b: &mut Vec<u8>, tag: u8, name: &str, val: &str| {
            b.push(tag);
            b.extend_from_slice(&(name.len() as u16).to_be_bytes());
            b.extend_from_slice(name.as_bytes());
            b.extend_from_slice(&(val.len() as u16).to_be_bytes());
            b.extend_from_slice(val.as_bytes());
        };
        add(&mut buf, TAG_CHARSET, "attributes-charset", "utf-8");
        add(&mut buf, TAG_NATURAL_LANGUAGE, "attributes-natural-language", "en");
        add(&mut buf, TAG_URI, "printer-uri", "ipp://127.0.0.1:8631/ipp/print");
        if let Some(fmt) = doc_format {
            add(&mut buf, TAG_MIME_MEDIA_TYPE, "document-format", fmt);
        }
        buf.push(TAG_END_ATTRS);
        buf.extend_from_slice(payload);
        buf
    }

    #[tokio::test]
    async fn ipp_get_attributes_and_print_job() {
        let dump_dir: PathBuf = std::env::temp_dir().join(format!(
            "m1136-ipp-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dump_dir);
        let transport = FileDumpTransport::new(&dump_dir).unwrap();
        let state = AppState::new(
            "ipp://127.0.0.1:8631/ipp/print".into(),
            "HP-M1136-Test".into(),
            M1136Profile::default(),
            Box::new(transport),
        );
        let app = build_router(state);

        // 1. Get-Printer-Attributes
        let req_bytes = build_ipp_req(OP_GET_PRINTER_ATTRIBUTES, 1, None, &[]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // Use raw HTTP/1.1 over TcpStream so we don't need an HTTP client dev-dependency.
        let send_http_post = |addr, body: Vec<u8>| async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let hdr = format!(
                "POST /ipp/print HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(hdr.as_bytes()).await.unwrap();
            stream.write_all(&body).await.unwrap();
            let mut resp = Vec::new();
            stream.read_to_end(&mut resp).await.unwrap();
            let sep = resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let head = String::from_utf8_lossy(&resp[..sep]).to_string();
            let payload = resp[sep + 4..].to_vec();
            (head, payload)
        };

        let (head1, body1) = send_http_post(addr, req_bytes).await;
        assert!(head1.contains("200 OK"), "unexpected head: {head1}");
        assert_eq!(u16::from_be_bytes([body1[2], body1[3]]), STATUS_OK);
        assert!(String::from_utf8_lossy(&body1).contains("image/pwg-raster"));

        // 2. Print-Job with synthetic RaS2 PWG-Raster page
        let mut bmp = MonoBitmap::new_white(64, 32, 600, 600).unwrap();
        for x in 4..60 {
            bmp.set_pixel(x, 16, true);
        }
        let pwg = encode_pwg_raster_black1(&bmp);
        let print_req = build_ipp_req(OP_PRINT_JOB, 2, Some("image/pwg-raster"), &pwg);
        let (head2, body2) = send_http_post(addr, print_req).await;
        assert!(head2.contains("200 OK"), "unexpected head: {head2}");
        assert_eq!(u16::from_be_bytes([body2[2], body2[3]]), STATUS_OK);

        let dumped = std::fs::read(dump_dir.join("job-0001.zjs")).unwrap();
        let decoded = decode_stream(&dumped).unwrap();
        assert!(decoded.chunks.iter().any(|c| c.chunk_type == 0x04)); // ZJT_JBIG_BIH
        assert!(decoded.chunks.iter().any(|c| c.chunk_type == 0x05)); // ZJT_JBIG_BID

        server_task.abort();
        let _ = std::fs::remove_dir_all(&dump_dir);
    }
}
