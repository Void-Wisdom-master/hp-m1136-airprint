//! Axum-based IPP Everywhere HTTP server and job dispatcher.

use crate::ipp::*;
use crate::Result;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use m1136_protocol::{transcode_document, M1136Profile};
use m1136_usb::PrinterTransport;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tracing::{error, info, warn};

const IPP_CONTENT_TYPE: &str = "application/ipp";
pub const MAX_HTTP_BODY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_JOB_HISTORY: usize = 1024;

#[derive(Debug, Clone)]
pub struct JobRecord {
    pub id: u32,
    pub name: String,
    pub state: i32, // 3=pending, 5=processing, 7=canceled, 9=completed
}

#[derive(Clone)]
pub struct AppState {
    printer_uri: String,
    printer_name: String,
    profile: M1136Profile,
    transport: Arc<dyn PrinterTransport>,
    next_job_id: Arc<AtomicU32>,
    jobs: Arc<Mutex<BTreeMap<u32, JobRecord>>>,
}

impl AppState {
    pub fn new(
        printer_uri: String,
        printer_name: String,
        profile: M1136Profile,
        transport: Box<dyn PrinterTransport>,
    ) -> Self {
        Self {
            printer_uri,
            printer_name,
            profile,
            transport: Arc::from(transport),
            next_job_id: Arc::new(AtomicU32::new(1)),
            jobs: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn alloc_job_id(&self) -> u32 {
        loop {
            let cur = self.next_job_id.load(Ordering::Relaxed);
            let id = if cur == 0 || cur > i32::MAX as u32 {
                1
            } else {
                cur
            };
            let next = if id == i32::MAX as u32 { 1 } else { id + 1 };
            if self
                .next_job_id
                .compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return id;
            }
        }
    }

    fn insert_job(&self, record: JobRecord) {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.insert(record.id, record);
        while jobs.len() > MAX_JOB_HISTORY {
            if let Some(&oldest) = jobs.keys().next() {
                jobs.remove(&oldest);
            } else {
                break;
            }
        }
    }

    /// Pure, directly testable IPP dispatch seam.
    pub fn dispatch_ipp(&self, body: &[u8]) -> Vec<u8> {
        let req = match IppRequest::parse(body) {
            Ok(r) => r,
            Err(e) => {
                warn!(error = %e, "malformed IPP request");
                return IppResponseBuilder::new(2, 0, STATUS_CLIENT_ERROR_BAD_REQUEST, 0)
                    .attr_str(TAG_TEXT_NO_LANG, "status-message", &e.to_string())
                    .finish();
            }
        };

        info!(
            op = format_args!("0x{:04x}", req.operation_id),
            req_id = req.request_id,
            job_id = ?req.job_id,
            doc_format = ?req.document_format,
            payload_len = req.payload.len(),
            "IPP request"
        );
        match req.operation_id {
            OP_GET_PRINTER_ATTRIBUTES => handle_get_printer_attributes(self, &req),
            OP_VALIDATE_JOB => handle_validate_job(&req),
            OP_PRINT_JOB => handle_print_job(self, &req),
            OP_CREATE_JOB => handle_create_job(self, &req),
            OP_SEND_DOCUMENT => handle_send_document(self, &req),
            OP_GET_JOB_ATTRIBUTES => handle_get_job_attributes(self, &req),
            OP_GET_JOBS => handle_get_jobs(self, &req),
            OP_CANCEL_JOB => handle_cancel_job(self, &req),
            other => {
                warn!(op = format_args!("0x{other:04x}"), "unsupported IPP operation");
                IppResponseBuilder::new(
                    req.version_major,
                    req.version_minor,
                    STATUS_SERVER_ERROR_OP_NOT_SUPPORTED,
                    req.request_id,
                )
                .attr_str(TAG_TEXT_NO_LANG, "status-message", "operation not supported")
                .finish()
            }
        }
    }
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(health_page).post(handle_ipp))
        .route("/ipp/print", post(handle_ipp))
        .layer(DefaultBodyLimit::max(MAX_HTTP_BODY_BYTES))
        .with_state(state)
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

async fn health_page(State(state): State<AppState>) -> Response {
    let name = escape_html(&state.printer_name);
    let uri = escape_html(&state.printer_uri);
    let body = format!(
        "<!doctype html><html><head><meta charset='utf-8'><title>{name}</title></head>\
         <body><h1>{name}</h1><p>IPP Everywhere URI: <code>{uri}</code></p>\
         <p>Status: Idle (user-space Rust bridge, no macOS system modifications)</p>\
         </body></html>"
    );
    (
        StatusCode::OK,
        [
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'",
            ),
        ],
        Html(body),
    )
        .into_response()
}

async fn handle_ipp(State(state): State<AppState>, body: Bytes) -> Response {
    let resp_bytes = tokio::task::spawn_blocking(move || state.dispatch_ipp(&body))
        .await
        .unwrap_or_else(|e| {
            error!(error = %e, "IPP dispatch task panicked");
            IppResponseBuilder::new(2, 0, STATUS_SERVER_ERROR_INTERNAL, 0)
                .attr_str(TAG_TEXT_NO_LANG, "status-message", "internal server error")
                .finish()
        });
    ipp_response(resp_bytes)
}

fn ipp_response(bytes: Vec<u8>) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, IPP_CONTENT_TYPE)],
        bytes,
    )
        .into_response()
}

fn handle_get_printer_attributes(state: &AppState, req: &IppRequest) -> Vec<u8> {
    let mut b =
        IppResponseBuilder::new(req.version_major, req.version_minor, STATUS_OK, req.request_id);
    b.begin_group(TAG_PRINTER_ATTRS);
    b.attr_str(TAG_URI, "printer-uri-supported", &state.printer_uri);
    b.attr_str(TAG_KEYWORD, "uri-security-supported", "none");
    b.attr_str(TAG_KEYWORD, "uri-authentication-supported", "none");
    b.attr_str(TAG_NAME_NO_LANG, "printer-name", &state.printer_name);
    b.attr_str(
        TAG_TEXT_NO_LANG,
        "printer-make-and-model",
        "HP LaserJet Professional M1136 MFP",
    );
    b.attr_i32(TAG_ENUM, "printer-state", 3); // 3 = idle
    b.attr_str(TAG_KEYWORD, "printer-state-reasons", "none");
    b.attr_bool("printer-is-accepting-jobs", true);
    b.attr_str(TAG_CHARSET, "charset-configured", "utf-8");
    b.attr_str(TAG_CHARSET, "charset-supported", "utf-8");
    b.attr_str(TAG_NATURAL_LANGUAGE, "natural-language-configured", "en");
    b.attr_str(TAG_NATURAL_LANGUAGE, "generated-natural-language-supported", "en");
    b.attr_str_multi(TAG_KEYWORD, "ipp-versions-supported", &["2.0", "1.1"]);
    b.attr_str_multi(
        TAG_MIME_MEDIA_TYPE,
        "document-format-supported",
        &["image/pwg-raster", "application/octet-stream"],
    );
    b.attr_str(
        TAG_MIME_MEDIA_TYPE,
        "document-format-default",
        "image/pwg-raster",
    );
    b.attr_resolution("printer-resolution-default", 600, 600);
    b.attr_resolution("printer-resolution-supported", 600, 600);
    b.attr_resolution("pwg-raster-document-resolution-supported", 600, 600);
    b.attr_str_multi(
        TAG_KEYWORD,
        "pwg-raster-document-type-supported",
        &["black_1", "sgray_8"],
    );
    b.attr_str_multi(
        TAG_KEYWORD,
        "media-supported",
        &["iso_a4_210x297mm", "na_letter_8.5x11in"],
    );
    b.attr_str(TAG_KEYWORD, "media-default", "iso_a4_210x297mm");
    b.attr_bool("color-supported", false);
    b.attr_str(TAG_KEYWORD, "sides-default", "one-sided");
    b.attr_str(TAG_KEYWORD, "sides-supported", "one-sided");
    b.attr_str(TAG_KEYWORD, "compression-supported", "none");
    b.attr_str(
        TAG_URI,
        "printer-uuid",
        "urn:uuid:1136042a-03f0-4000-8000-000000001136",
    );
    b.attr_i32_multi(
        TAG_ENUM,
        "operations-supported",
        &[
            OP_PRINT_JOB as i32,
            OP_VALIDATE_JOB as i32,
            OP_CREATE_JOB as i32,
            OP_SEND_DOCUMENT as i32,
            OP_CANCEL_JOB as i32,
            OP_GET_JOB_ATTRIBUTES as i32,
            OP_GET_JOBS as i32,
            OP_GET_PRINTER_ATTRIBUTES as i32,
        ],
    );
    b.attr_i32(TAG_INTEGER, "queued-job-count", 0);
    b.attr_str(TAG_KEYWORD, "pdl-override-supported", "attempted");
    b.finish()
}

fn is_supported_document_format(fmt: Option<&str>) -> bool {
    matches!(fmt, None | Some("image/pwg-raster") | Some("application/octet-stream"))
}

fn handle_validate_job(req: &IppRequest) -> Vec<u8> {
    let status = if is_supported_document_format(req.document_format.as_deref()) {
        STATUS_OK
    } else {
        STATUS_CLIENT_ERROR_DOC_FORMAT_NOT_SUPPORTED
    };
    IppResponseBuilder::new(req.version_major, req.version_minor, status, req.request_id).finish()
}

fn handle_create_job(state: &AppState, req: &IppRequest) -> Vec<u8> {
    let job_id = state.alloc_job_id();
    let name = req
        .job_name
        .clone()
        .unwrap_or_else(|| format!("job-{job_id}"));
    state.insert_job(JobRecord {
        id: job_id,
        name,
        state: 3, // pending
    });
    let mut b =
        IppResponseBuilder::new(req.version_major, req.version_minor, STATUS_OK, req.request_id);
    b.begin_group(TAG_JOB_ATTRS);
    b.attr_i32(TAG_INTEGER, "job-id", job_id as i32);
    b.attr_str(TAG_URI, "job-uri", &format!("{}/job/{job_id}", state.printer_uri));
    b.attr_i32(TAG_ENUM, "job-state", 3);
    b.finish()
}

fn handle_print_job(state: &AppState, req: &IppRequest) -> Vec<u8> {
    if !is_supported_document_format(req.document_format.as_deref()) {
        return IppResponseBuilder::new(
            req.version_major,
            req.version_minor,
            STATUS_CLIENT_ERROR_DOC_FORMAT_NOT_SUPPORTED,
            req.request_id,
        )
        .attr_str(TAG_TEXT_NO_LANG, "status-message", "document-format not supported")
        .finish();
    }
    let job_id = state.alloc_job_id();
    let name = req
        .job_name
        .clone()
        .unwrap_or_else(|| format!("job-{job_id}"));
    match process_job_payload(state, &req.payload, req.copies) {
        Ok(()) => {
            state.insert_job(JobRecord {
                id: job_id,
                name,
                state: 9, // completed
            });
            let mut b = IppResponseBuilder::new(
                req.version_major,
                req.version_minor,
                STATUS_OK,
                req.request_id,
            );
            b.begin_group(TAG_JOB_ATTRS);
            b.attr_i32(TAG_INTEGER, "job-id", job_id as i32);
            b.attr_str(TAG_URI, "job-uri", &format!("{}/job/{job_id}", state.printer_uri));
            b.attr_i32(TAG_ENUM, "job-state", 9);
            b.finish()
        }
        Err(e) => {
            error!(job_id, error = %e, "print job failed");
            IppResponseBuilder::new(
                req.version_major,
                req.version_minor,
                STATUS_SERVER_ERROR_INTERNAL,
                req.request_id,
            )
            .attr_str(TAG_TEXT_NO_LANG, "status-message", &e.to_string())
            .finish()
        }
    }
}

fn handle_send_document(state: &AppState, req: &IppRequest) -> Vec<u8> {
    if !is_supported_document_format(req.document_format.as_deref()) {
        warn!(doc_format = ?req.document_format, "Send-Document unsupported format");
        return IppResponseBuilder::new(
            req.version_major,
            req.version_minor,
            STATUS_CLIENT_ERROR_DOC_FORMAT_NOT_SUPPORTED,
            req.request_id,
        )
        .attr_str(TAG_TEXT_NO_LANG, "status-message", "document-format not supported")
        .finish();
    }
    let job_id = req.job_id.unwrap_or(0);
    if !state
        .jobs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&job_id)
    {
        warn!(job_id, "Send-Document job not found");
        return IppResponseBuilder::new(
            req.version_major,
            req.version_minor,
            STATUS_CLIENT_ERROR_NOT_FOUND,
            req.request_id,
        )
        .finish();
    }
    match process_job_payload(state, &req.payload, req.copies) {
        Ok(()) => {
            if let Some(j) = state
                .jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&job_id)
            {
                j.state = 9;
            }
            let mut b = IppResponseBuilder::new(
                req.version_major,
                req.version_minor,
                STATUS_OK,
                req.request_id,
            );
            b.begin_group(TAG_JOB_ATTRS);
            b.attr_i32(TAG_INTEGER, "job-id", job_id as i32);
            b.attr_i32(TAG_ENUM, "job-state", 9);
            b.finish()
        }
        Err(e) => {
            error!(job_id, error = %e, "Send-Document failed");
            IppResponseBuilder::new(
                req.version_major,
                req.version_minor,
                STATUS_SERVER_ERROR_INTERNAL,
                req.request_id,
            )
            .attr_str(TAG_TEXT_NO_LANG, "status-message", &e.to_string())
            .finish()
        }
    }
}

fn handle_get_job_attributes(state: &AppState, req: &IppRequest) -> Vec<u8> {
    let job_id = req.job_id.unwrap_or(0);
    let jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
    let Some(job) = jobs.get(&job_id) else {
        return IppResponseBuilder::new(
            req.version_major,
            req.version_minor,
            STATUS_CLIENT_ERROR_NOT_FOUND,
            req.request_id,
        )
        .finish();
    };
    let mut b =
        IppResponseBuilder::new(req.version_major, req.version_minor, STATUS_OK, req.request_id);
    b.begin_group(TAG_JOB_ATTRS);
    b.attr_i32(TAG_INTEGER, "job-id", job.id as i32);
    b.attr_str(TAG_NAME_NO_LANG, "job-name", &job.name);
    b.attr_i32(TAG_ENUM, "job-state", job.state);
    b.finish()
}

fn handle_get_jobs(state: &AppState, req: &IppRequest) -> Vec<u8> {
    let jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
    let mut b =
        IppResponseBuilder::new(req.version_major, req.version_minor, STATUS_OK, req.request_id);
    for job in jobs.values().rev().take(32) {
        b.begin_group(TAG_JOB_ATTRS);
        b.attr_i32(TAG_INTEGER, "job-id", job.id as i32);
        b.attr_str(TAG_NAME_NO_LANG, "job-name", &job.name);
        b.attr_i32(TAG_ENUM, "job-state", job.state);
    }
    b.finish()
}

fn handle_cancel_job(state: &AppState, req: &IppRequest) -> Vec<u8> {
    let job_id = req.job_id.unwrap_or(0);
    let mut jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
    let Some(job) = jobs.get_mut(&job_id) else {
        return IppResponseBuilder::new(
            req.version_major,
            req.version_minor,
            STATUS_CLIENT_ERROR_NOT_FOUND,
            req.request_id,
        )
        .finish();
    };
    job.state = 7; // canceled
    IppResponseBuilder::new(req.version_major, req.version_minor, STATUS_OK, req.request_id)
        .finish()
}

fn process_job_payload(state: &AppState, payload: &[u8], copies: Option<u32>) -> Result<()> {
    let mut profile = state.profile.clone();
    if let Some(c) = copies {
        profile.copies = c.clamp(1, MAX_COPIES);
    }
    let zjs = transcode_document(payload, &profile)?;
    state.transport.send_job(&zjs)?;
    Ok(())
}
