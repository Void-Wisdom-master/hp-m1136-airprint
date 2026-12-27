use m1136_usb::{parse_ieee1284_id_response, FileDumpTransport, PrinterTransport};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

fn temp_dir(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("m1136-usb-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    p
}

#[test]
fn parse_ieee1284_never_panics_on_short_or_malformed_lengths() {
    assert_eq!(parse_ieee1284_id_response(&[], 0), "");
    assert_eq!(parse_ieee1284_id_response(&[0x00], 1), "");
    assert_eq!(parse_ieee1284_id_response(&[0x00, 0x00], 2), "");
    // Previously panicked with slice index start (2) > end (1)!
    assert_eq!(parse_ieee1284_id_response(&[0x00, 0x01, b'A'], 3), "");
    assert_eq!(parse_ieee1284_id_response(&[0x00, 0x02], 2), "");
    // Declared length larger than n -> clamped safely
    assert_eq!(parse_ieee1284_id_response(&[0xFF, 0xFF, b'H', b'P'], 4), "HP");
    // n larger than buffer slice -> clamped safely
    assert_eq!(parse_ieee1284_id_response(&[0x00, 0x04, b'O', b'K'], 99), "OK");
    // Valid IEEE 1284 string
    let s = "MFG:HP;MDL:M1136;";
    let total = (2 + s.len()) as u16;
    let mut buf = Vec::new();
    buf.extend_from_slice(&total.to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
    assert_eq!(parse_ieee1284_id_response(&buf, buf.len()), s);
}

#[test]
fn file_dump_restart_does_not_overwrite_and_is_concurrent_safe() {
    let dir = temp_dir("restart-concurrent");
    {
        let t1 = FileDumpTransport::new(&dir).unwrap();
        t1.send_job(b"first-job").unwrap();
    }
    assert_eq!(std::fs::read(dir.join("job-0001.zjs")).unwrap(), b"first-job");

    // Reopen on same dir -> must NOT overwrite job-0001.zjs
    let t2 = Arc::new(FileDumpTransport::new(&dir).unwrap());
    let mut handles = Vec::new();
    for i in 0..8 {
        let t = Arc::clone(&t2);
        handles.push(thread::spawn(move || {
            t.send_job(format!("job-body-{i}").as_bytes()).unwrap();
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    assert_eq!(std::fs::read(dir.join("job-0001.zjs")).unwrap(), b"first-job");

    let mut zjs_count = 0usize;
    let mut tmp_count = 0usize;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        if name.ends_with(".zjs") {
            zjs_count += 1;
        }
        if name.contains(".tmp.") {
            tmp_count += 1;
        }
    }
    assert_eq!(zjs_count, 9, "expected 1 initial + 8 concurrent jobs");
    assert_eq!(tmp_count, 0, "no leftover temp files should remain");

    let _ = std::fs::remove_dir_all(&dir);
}
