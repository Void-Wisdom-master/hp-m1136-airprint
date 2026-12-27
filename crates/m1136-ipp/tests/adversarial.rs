use m1136_ipp::ipp::{
    IppRequest, IppResponseBuilder, MAX_IPP_ATTRS, OP_CANCEL_JOB, OP_CREATE_JOB, OP_GET_JOBS,
    OP_GET_JOB_ATTRIBUTES, OP_GET_PRINTER_ATTRIBUTES, OP_PRINT_JOB, OP_SEND_DOCUMENT,
    OP_VALIDATE_JOB, STATUS_CLIENT_ERROR_BAD_REQUEST, STATUS_CLIENT_ERROR_DOC_FORMAT_NOT_SUPPORTED,
    STATUS_CLIENT_ERROR_NOT_FOUND, STATUS_OK, STATUS_SERVER_ERROR_INTERNAL,
    STATUS_SERVER_ERROR_OP_NOT_SUPPORTED, TAG_CHARSET, TAG_END_ATTRS, TAG_INTEGER,
    TAG_MIME_MEDIA_TYPE, TAG_NAME_NO_LANG, TAG_NATURAL_LANGUAGE, TAG_OPERATION_ATTRS,
    TAG_TEXT_NO_LANG, TAG_URI,
};
use m1136_ipp::{build_router, AppState, MAX_JOB_HISTORY};
use m1136_protocol::raster::encode_pwg_raster_black1;
use m1136_protocol::zjs::{decode_stream, ItemValue, ZJI_DMCOPIES};
use m1136_protocol::{M1136Profile, MonoBitmap};
use m1136_usb::{DeviceInfo, PrinterTransport, Result as UsbResult};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct CountingTransport {
    calls: Arc<AtomicUsize>,
    last_job: Arc<Mutex<Vec<u8>>>,
}

impl PrinterTransport for CountingTransport {
    fn device_info(&self) -> UsbResult<DeviceInfo> {
        Ok(DeviceInfo {
            name: "MockM1136".into(),
            vendor_id: 0x03F0,
            product_id: 0x0000,
            ieee1284_id: None,
        })
    }

    fn send_job(&self, data: &[u8]) -> UsbResult<()> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        *self.last_job.lock().unwrap() = data.to_vec();
        Ok(())
    }
}

fn push_attr(b: &mut Vec<u8>, tag: u8, name: &str, val: &[u8]) {
    b.push(tag);
    b.extend_from_slice(&(name.len() as u16).to_be_bytes());
    b.extend_from_slice(name.as_bytes());
    b.extend_from_slice(&(val.len() as u16).to_be_bytes());
    b.extend_from_slice(val);
}

fn build_req(
    op: u16,
    req_id: u32,
    job_id: Option<u32>,
    doc_format: Option<&str>,
    job_name: Option<&str>,
    payload: &[u8],
) -> Vec<u8> {
    let mut b = Vec::new();
    b.push(2);
    b.push(0);
    b.extend_from_slice(&op.to_be_bytes());
    b.extend_from_slice(&req_id.to_be_bytes());
    b.push(TAG_OPERATION_ATTRS);
    push_attr(&mut b, TAG_CHARSET, "attributes-charset", b"utf-8");
    push_attr(&mut b, TAG_NATURAL_LANGUAGE, "attributes-natural-language", b"en");
    push_attr(&mut b, TAG_URI, "printer-uri", b"ipp://127.0.0.1:8631/ipp/print");
    if let Some(id) = job_id {
        push_attr(&mut b, TAG_INTEGER, "job-id", &(id as i32).to_be_bytes());
    }
    if let Some(fmt) = doc_format {
        push_attr(&mut b, TAG_MIME_MEDIA_TYPE, "document-format", fmt.as_bytes());
    }
    if let Some(name) = job_name {
        push_attr(&mut b, TAG_NAME_NO_LANG, "job-name", name.as_bytes());
    }
    b.push(TAG_END_ATTRS);
    b.extend_from_slice(payload);
    b
}

fn resp_status(resp: &[u8]) -> u16 {
    u16::from_be_bytes([resp[2], resp[3]])
}

fn parse_attr_tags(resp: &[u8]) -> Vec<(String, u8)> {
    let mut pos = 8usize;
    let mut cur_name = String::new();
    let mut out = Vec::new();
    while pos < resp.len() {
        let tag = resp[pos];
        pos += 1;
        if tag == TAG_END_ATTRS {
            break;
        }
        if tag <= 0x0F {
            cur_name.clear();
            continue;
        }
        let nlen = u16::from_be_bytes([resp[pos], resp[pos + 1]]) as usize;
        pos += 2;
        if nlen > 0 {
            cur_name = String::from_utf8_lossy(&resp[pos..pos + nlen]).into_owned();
        }
        pos += nlen;
        let vlen = u16::from_be_bytes([resp[pos], resp[pos + 1]]) as usize;
        pos += 2 + vlen;
        out.push((cur_name.clone(), tag));
    }
    out
}

fn extract_job_id(resp: &[u8]) -> u32 {
    let mut pos = 8usize;
    let mut cur_name = String::new();
    while pos < resp.len() {
        let tag = resp[pos];
        pos += 1;
        if tag == TAG_END_ATTRS {
            break;
        }
        if tag <= 0x0F {
            cur_name.clear();
            continue;
        }
        let nlen = u16::from_be_bytes([resp[pos], resp[pos + 1]]) as usize;
        pos += 2;
        if nlen > 0 {
            cur_name = String::from_utf8_lossy(&resp[pos..pos + nlen]).into_owned();
        }
        pos += nlen;
        let vlen = u16::from_be_bytes([resp[pos], resp[pos + 1]]) as usize;
        pos += 2;
        let val = &resp[pos..pos + vlen];
        pos += vlen;
        if cur_name == "job-id" && val.len() == 4 {
            return u32::from_be_bytes([val[0], val[1], val[2], val[3]]);
        }
    }
    panic!("job-id not found in response");
}

#[test]
fn ipp_parser_rejects_malformed_and_attr_flood() {
    assert!(IppRequest::parse(b"").is_err());
    assert!(IppRequest::parse(b"1234567").is_err());
    // Missing TAG_END_ATTRS (0x03)
    assert!(IppRequest::parse(&[2, 0, 0, 0x0B, 0, 0, 0, 1, TAG_OPERATION_ATTRS]).is_err());
    // Truncated attribute name length
    assert!(IppRequest::parse(&[2, 0, 0, 0x0B, 0, 0, 0, 1, TAG_KEYWORD_DUMMY]).is_err());

    // Attribute count flood > MAX_IPP_ATTRS
    let mut flood = vec![2, 0, 0, 0x0B, 0, 0, 0, 1, TAG_OPERATION_ATTRS];
    for _ in 0..=MAX_IPP_ATTRS {
        push_attr(&mut flood, TAG_TEXT_NO_LANG, "x", b"y");
    }
    flood.push(TAG_END_ATTRS);
    assert!(IppRequest::parse(&flood).is_err());
}

const TAG_KEYWORD_DUMMY: u8 = 0x44;

#[test]
fn ipp_response_builder_clamps_oversized_values_without_wrapping() {
    let huge = vec![b'A'; 70_000];
    let resp = IppResponseBuilder::new(2, 0, STATUS_OK, 42)
        .attr_raw(TAG_TEXT_NO_LANG, "big", &huge)
        .finish();
    // Must still parse cleanly as a valid IPP message ending with TAG_END_ATTRS
    let parsed = IppRequest::parse(&resp).unwrap();
    assert_eq!(parsed.request_id, 42);
    // Find "big" attribute value length and confirm it is clamped to u16::MAX (65535), not 4464
    let needle = b"big";
    let idx = resp.windows(needle.len()).position(|w| w == needle).unwrap();
    let vlen = u16::from_be_bytes([resp[idx + 3], resp[idx + 4]]) as usize;
    assert_eq!(vlen, u16::MAX as usize);
}

#[test]
fn ipp_state_machine_and_rfc_tags_and_eviction() {
    let calls = Arc::new(AtomicUsize::new(0));
    let last_job = Arc::new(Mutex::new(Vec::new()));
    let state = AppState::new(
        "ipp://127.0.0.1:8631/ipp/print".into(),
        "HP-M1136".into(),
        M1136Profile::default(),
        Box::new(CountingTransport {
            calls: Arc::clone(&calls),
            last_job: Arc::clone(&last_job),
        }),
    );

    // 1. Get-Printer-Attributes uses TAG_CHARSET and advertises required AirPrint attrs
    let attrs_resp = state.dispatch_ipp(&build_req(OP_GET_PRINTER_ATTRIBUTES, 1, None, None, None, &[]));
    assert_eq!(resp_status(&attrs_resp), STATUS_OK);
    let tags = parse_attr_tags(&attrs_resp);
    assert!(tags.contains(&("charset-configured".into(), TAG_CHARSET)));
    assert!(tags.contains(&("charset-supported".into(), TAG_CHARSET)));
    assert!(tags.iter().any(|(k, _)| k == "operations-supported"));
    assert!(tags.iter().any(|(k, _)| k == "printer-uuid"));

    // 2. Validate-Job
    assert_eq!(
        resp_status(&state.dispatch_ipp(&build_req(
            OP_VALIDATE_JOB,
            2,
            None,
            Some("image/pwg-raster"),
            None,
            &[]
        ))),
        STATUS_OK
    );
    assert_eq!(
        resp_status(&state.dispatch_ipp(&build_req(
            OP_VALIDATE_JOB,
            3,
            None,
            Some("image/urf"),
            None,
            &[]
        ))),
        STATUS_CLIENT_ERROR_DOC_FORMAT_NOT_SUPPORTED
    );

    // 3. Create-Job -> Get-Job-Attributes -> Send-Document -> Cancel-Job
    let create_resp = state.dispatch_ipp(&build_req(OP_CREATE_JOB, 4, None, None, Some("doc1"), &[]));
    assert_eq!(resp_status(&create_resp), STATUS_OK);
    let jid = extract_job_id(&create_resp);

    assert_eq!(
        resp_status(&state.dispatch_ipp(&build_req(OP_GET_JOB_ATTRIBUTES, 5, Some(jid), None, None, &[]))),
        STATUS_OK
    );

    let bmp = MonoBitmap::new_white(32, 16, 600, 600).unwrap();
    let pwg = encode_pwg_raster_black1(&bmp);
    assert_eq!(
        resp_status(&state.dispatch_ipp(&build_req(OP_SEND_DOCUMENT, 6, Some(jid), None, None, &pwg))),
        STATUS_OK
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    assert_eq!(
        resp_status(&state.dispatch_ipp(&build_req(OP_CANCEL_JOB, 7, Some(jid), None, None, &[]))),
        STATUS_OK
    );

    // 4. Unknown job-id / unsupported op / malformed request
    assert_eq!(
        resp_status(&state.dispatch_ipp(&build_req(OP_GET_JOB_ATTRIBUTES, 8, Some(999_999), None, None, &[]))),
        STATUS_CLIENT_ERROR_NOT_FOUND
    );
    assert_eq!(
        resp_status(&state.dispatch_ipp(&build_req(0x00FF, 9, None, None, None, &[]))),
        STATUS_SERVER_ERROR_OP_NOT_SUPPORTED
    );
    assert_eq!(
        resp_status(&state.dispatch_ipp(b"bad")),
        STATUS_CLIENT_ERROR_BAD_REQUEST
    );

    // 5. Junk containing JZJZ must fail and NOT invoke transport
    let junk_resp = state.dispatch_ipp(&build_req(
        OP_PRINT_JOB,
        10,
        None,
        Some("application/octet-stream"),
        None,
        b"fake JZJZ junk payload",
    ));
    assert_eq!(resp_status(&junk_resp), STATUS_SERVER_ERROR_INTERNAL);
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    // 5b. Unsupported document-format on Print-Job returns 0x040A (not 0x0500)
    let bad_fmt_resp = state.dispatch_ipp(&build_req(
        OP_PRINT_JOB,
        11,
        None,
        Some("image/urf"),
        None,
        &pwg,
    ));
    assert_eq!(
        resp_status(&bad_fmt_resp),
        STATUS_CLIENT_ERROR_DOC_FORMAT_NOT_SUPPORTED
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    // 5c. OP_GET_JOBS returns STATUS_OK and negative job-id is rejected
    assert_eq!(
        resp_status(&state.dispatch_ipp(&build_req(OP_GET_JOBS, 12, None, None, None, &[]))),
        STATUS_OK
    );
    let mut neg_req = build_req(OP_GET_JOB_ATTRIBUTES, 13, None, None, None, &[]);
    let end_pos = neg_req.len() - 1;
    neg_req.truncate(end_pos);
    push_attr(&mut neg_req, TAG_INTEGER, "job-id", &(-1i32).to_be_bytes());
    neg_req.push(TAG_END_ATTRS);
    assert_eq!(
        resp_status(&state.dispatch_ipp(&neg_req)),
        STATUS_CLIENT_ERROR_NOT_FOUND
    );

    // 5d. Excessive copies (500) clamped to 99 to prevent paper-exhaustion DoS
    let mut copies_req = build_req(OP_PRINT_JOB, 14, None, Some("image/pwg-raster"), None, &[]);
    copies_req.truncate(copies_req.len() - 1);
    push_attr(&mut copies_req, TAG_INTEGER, "copies", &500i32.to_be_bytes());
    copies_req.push(TAG_END_ATTRS);
    copies_req.extend_from_slice(&pwg);
    assert_eq!(resp_status(&state.dispatch_ipp(&copies_req)), STATUS_OK);
    let decoded = decode_stream(&last_job.lock().unwrap()).unwrap();
    let dm_copies = decoded.chunks[1]
        .items
        .iter()
        .find(|i| i.id == ZJI_DMCOPIES)
        .unwrap();
    assert_eq!(dm_copies.value, ItemValue::U32(99));

    // 5e. Zero copies in profile clamped to 1
    let mut zero_profile = M1136Profile::default();
    zero_profile.copies = 0;
    let zero_zjs = m1136_protocol::encode_document(&[bmp], &zero_profile).unwrap();
    let zero_dec = decode_stream(&zero_zjs).unwrap();
    assert_eq!(
        zero_dec.chunks[1]
            .items
            .iter()
            .find(|i| i.id == ZJI_DMCOPIES)
            .unwrap()
            .value,
        ItemValue::U32(1)
    );

    // 6. Job history eviction keeps oldest jobs bounded
    for i in 0..(MAX_JOB_HISTORY + 20) {
        let r = state.dispatch_ipp(&build_req(OP_CREATE_JOB, 100 + i as u32, None, None, None, &[]));
        assert_eq!(resp_status(&r), STATUS_OK);
    }
    assert_eq!(
        resp_status(&state.dispatch_ipp(&build_req(OP_GET_JOB_ATTRIBUTES, 9999, Some(jid), None, None, &[]))),
        STATUS_CLIENT_ERROR_NOT_FOUND
    );
}

#[tokio::test]
async fn http_server_escapes_html_allows_large_body_and_handles_concurrency() {
    let calls = Arc::new(AtomicUsize::new(0));
    let last_job = Arc::new(Mutex::new(Vec::new()));
    let state = AppState::new(
        "ipp://127.0.0.1:8631/ipp/print?a=1&b=2".into(),
        "<script>alert(1)</script>".into(),
        M1136Profile::default(),
        Box::new(CountingTransport {
            calls: Arc::clone(&calls),
            last_job: Arc::clone(&last_job),
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, build_router(state)).await.unwrap();
    });

    // 1. Health page escapes XSS
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("GET / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut html_resp = Vec::new();
    s.read_to_end(&mut html_resp).await.unwrap();
    let html_str = String::from_utf8_lossy(&html_resp);
    assert!(html_str.contains("200 OK"));
    assert!(!html_str.contains("<script>alert(1)</script>"));
    assert!(html_str.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    let html_lower = html_str.to_ascii_lowercase();
    assert!(html_lower.contains("x-content-type-options: nosniff"));
    assert!(html_lower.contains("x-frame-options: deny"));
    assert!(html_lower.contains("content-security-policy:"));

    // 1b. POST / root alias works for IPP clients posting to /
    let mut s_root = tokio::net::TcpStream::connect(addr).await.unwrap();
    let root_req = build_req(OP_GET_PRINTER_ATTRIBUTES, 99, None, None, None, &[]);
    let root_hdr = format!(
        "POST / HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        root_req.len()
    );
    s_root.write_all(root_hdr.as_bytes()).await.unwrap();
    s_root.write_all(&root_req).await.unwrap();
    let mut root_resp = Vec::new();
    s_root.read_to_end(&mut root_resp).await.unwrap();
    let root_sep = root_resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    assert!(String::from_utf8_lossy(&root_resp[..root_sep]).contains("200 OK"));
    assert_eq!(resp_status(&root_resp[root_sep + 4..]), STATUS_OK);

    // Helper for raw HTTP POST
    let post = |body: Vec<u8>| async move {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let hdr = format!(
            "POST /ipp/print HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        s.write_all(hdr.as_bytes()).await.unwrap();
        s.write_all(&body).await.unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).await.unwrap();
        let sep = resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (
            String::from_utf8_lossy(&resp[..sep]).to_string(),
            resp[sep + 4..].to_vec(),
        )
    };

    // 2. >2 MiB body (exceeds Axum default 2 MiB limit) succeeds without HTTP 413
    // Build a 3 MiB valid-sized black_1 PWG-Raster: 4096 px wide (512 B/line) x 6144 lines = 3 MiB
    let big_bmp = MonoBitmap::new_white(4096, 6144, 600, 600).unwrap();
    let big_pwg = encode_pwg_raster_black1(&big_bmp);
    assert!(big_pwg.len() > 2 * 1024 * 1024, "payload should exceed 2 MiB: {}", big_pwg.len());
    let (head, body) = post(build_req(OP_PRINT_JOB, 1, None, Some("image/pwg-raster"), None, &big_pwg)).await;
    assert!(head.contains("200 OK"), "unexpected HTTP response for >2 MiB body: {head}");
    assert_eq!(resp_status(&body), STATUS_OK);

    // 3. 16 concurrent print jobs succeed cleanly
    let small_bmp = MonoBitmap::new_white(64, 32, 600, 600).unwrap();
    let small_pwg = encode_pwg_raster_black1(&small_bmp);
    let mut futs = Vec::new();
    for i in 0..16u32 {
        let req = build_req(OP_PRINT_JOB, 10 + i, None, Some("image/pwg-raster"), None, &small_pwg);
        futs.push(post(req));
    }
    let mut set = tokio::task::JoinSet::new();
    for f in futs {
        set.spawn(f);
    }
    while let Some(res) = set.join_next().await {
        let (h, b) = res.unwrap();
        assert!(h.contains("200 OK"));
        assert_eq!(resp_status(&b), STATUS_OK);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 17);

    task.abort();
}
