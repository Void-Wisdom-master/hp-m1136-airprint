//! Printer transport abstraction, safe offline `FileDumpTransport`,
//! and optional `rusb`-based `UsbTransport` (enabled with feature `usb`).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;
use tracing::info;

pub const HP_VENDOR_ID: u16 = 0x03F0;
pub const HP_M1136_PRODUCT_ID: u16 = 0x042A;
pub const USB_CLASS_PRINTER: u8 = 0x07;
pub const USB_SUBCLASS_PRINTER: u8 = 0x01;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("USB support is not compiled in (rebuild with `--features usb`)")]
    UsbDisabled,

    #[error("no matching HP printer found on USB")]
    DeviceNotFound,

    #[error("USB error: {0}")]
    Usb(String),
}

pub type Result<T> = std::result::Result<T, TransportError>;

#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub ieee1284_id: Option<String>,
}

/// Abstract byte-stream sink for encoded M1136 print jobs.
/// Uses `&self` so each adapter encapsulates its own internal synchronization.
pub trait PrinterTransport: Send + Sync {
    fn device_info(&self) -> Result<DeviceInfo>;
    fn send_job(&self, data: &[u8]) -> Result<()>;
}

/// Safely parses an IEEE 1284 Device ID USB control response (`2-byte BE len + ASCII`).
pub fn parse_ieee1284_id_response(buf: &[u8], n: usize) -> String {
    let valid_n = n.min(buf.len());
    if valid_n < 2 {
        return String::new();
    }
    let declared_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
    let end = declared_len.min(valid_n);
    if end < 2 {
        return String::new();
    }
    String::from_utf8_lossy(&buf[2..end]).to_string()
}

/// Safe offline transport that writes each print job atomically as a `.zjs` file
/// without overwriting existing jobs across restarts.
#[derive(Debug)]
pub struct FileDumpTransport {
    dir: PathBuf,
    seq: AtomicU64,
}

impl FileDumpTransport {
    pub fn new(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        let mut max_seq = 0u64;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let fname = entry.file_name();
            if let Some(s) = fname.to_str() {
                if let Some(num) = s.strip_prefix("job-").and_then(|r| r.strip_suffix(".zjs")) {
                    if let Ok(v) = num.parse::<u64>() {
                        max_seq = max_seq.max(v);
                    }
                }
            }
        }
        Ok(Self {
            dir,
            seq: AtomicU64::new(max_seq.saturating_add(1)),
        })
    }

    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }
}

impl PrinterTransport for FileDumpTransport {
    fn device_info(&self) -> Result<DeviceInfo> {
        Ok(DeviceInfo {
            name: format!("FileDump({})", self.dir.display()),
            vendor_id: HP_VENDOR_ID,
            product_id: 0x0000,
            ieee1284_id: Some("MFG:HP;MDL:HP LaserJet Professional M1136 MFP;CMD:ZJS;".into()),
        })
    }

    fn send_job(&self, data: &[u8]) -> Result<()> {
        let pid = std::process::id();
        loop {
            let n = self.seq.fetch_add(1, Ordering::Relaxed);
            let final_path = self.dir.join(format!("job-{n:04}.zjs"));
            if final_path.exists() {
                continue;
            }
            let tmp_path = self.dir.join(format!("job-{n:04}.tmp.{pid}"));
            let mut file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
            {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(TransportError::Io(e)),
            };
            if let Err(e) = file.write_all(data).and_then(|()| file.sync_all()) {
                let _ = fs::remove_file(&tmp_path);
                return Err(TransportError::Io(e));
            }
            drop(file);
            if let Err(e) = fs::rename(&tmp_path, &final_path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(TransportError::Io(e));
            }
            info!(path = %final_path.display(), bytes = data.len(), "saved print job to disk");
            return Ok(());
        }
    }
}

/// Enumerates HP USB Printer Class devices (read-only).
pub fn probe_usb_printers() -> Result<Vec<DeviceInfo>> {
    #[cfg(feature = "usb")]
    {
        usb_impl::probe()
    }
    #[cfg(not(feature = "usb"))]
    {
        Err(TransportError::UsbDisabled)
    }
}

/// Streams a raw job directly to the first detected HP USB printer (Bulk-OUT).
pub fn send_raw_to_first_usb_printer(data: &[u8]) -> Result<DeviceInfo> {
    #[cfg(feature = "usb")]
    {
        let transport = usb_impl::UsbTransport::open_first_hp()?;
        let info = transport.device_info()?;
        transport.send_job(data)?;
        Ok(info)
    }
    #[cfg(not(feature = "usb"))]
    {
        let _ = data;
        Err(TransportError::UsbDisabled)
    }
}

#[cfg(feature = "usb")]
pub mod usb_impl {
    use super::*;
    use rusb::{Context, DeviceHandle, Direction, TransferType, UsbContext};
    use std::sync::Mutex;
    use std::time::Duration;

    const BULK_CHUNK_SIZE: usize = 16 * 1024;
    const USB_TIMEOUT: Duration = Duration::from_secs(10);

    pub struct UsbTransport {
        handle: Mutex<DeviceHandle<Context>>,
        interface_num: u8,
        out_endpoint: u8,
        info: DeviceInfo,
        detached_kernel: bool,
    }

    pub fn probe() -> Result<Vec<DeviceInfo>> {
        let ctx = Context::new().map_err(|e| TransportError::Usb(e.to_string()))?;
        let devices = ctx
            .devices()
            .map_err(|e| TransportError::Usb(e.to_string()))?;
        let mut found = Vec::new();

        for dev in devices.iter() {
            let desc = match dev.device_descriptor() {
                Ok(d) => d,
                Err(_) => continue,
            };
            if desc.vendor_id() != HP_VENDOR_ID {
                continue;
            }
            let Some((iface, _ep)) = find_printer_bulk_out(&dev) else {
                continue;
            };
            let ieee1284_id = dev
                .open()
                .ok()
                .and_then(|h| read_ieee1284_id(&h, iface).ok());
            found.push(DeviceInfo {
                name: format!("HP USB Printer {:04x}:{:04x}", desc.vendor_id(), desc.product_id()),
                vendor_id: desc.vendor_id(),
                product_id: desc.product_id(),
                ieee1284_id,
            });
        }
        Ok(found)
    }

    impl UsbTransport {
        pub fn open_first_hp() -> Result<Self> {
            let ctx = Context::new().map_err(|e| TransportError::Usb(e.to_string()))?;
            let devices = ctx
                .devices()
                .map_err(|e| TransportError::Usb(e.to_string()))?;

            // Prefer exact HP M1136 / M1136P PID (03f0:042a) so another HP printer on the
            // same Mac is never targeted accidentally; fall back to any HP Printer Class.
            let mut candidates = Vec::new();
            for dev in devices.iter() {
                let Ok(desc) = dev.device_descriptor() else {
                    continue;
                };
                if desc.vendor_id() != HP_VENDOR_ID {
                    continue;
                }
                let Some((interface_num, out_endpoint)) = find_printer_bulk_out(&dev) else {
                    continue;
                };
                candidates.push((desc.product_id() == HP_M1136_PRODUCT_ID, desc, dev, interface_num, out_endpoint));
            }
            candidates.sort_by_key(|(is_exact, _, _, _, _)| std::cmp::Reverse(*is_exact));

            if let Some((_, desc, dev, interface_num, out_endpoint)) = candidates.into_iter().next() {
                let handle = dev
                    .open()
                    .map_err(|e| TransportError::Usb(format!("failed to open USB device: {e}")))?;

                let _ = handle.set_auto_detach_kernel_driver(true);
                let detached_kernel = handle
                    .kernel_driver_active(interface_num)
                    .unwrap_or(false);
                if detached_kernel {
                    let _ = handle.detach_kernel_driver(interface_num);
                }

                handle.claim_interface(interface_num).map_err(|e| {
                    TransportError::Usb(format!("failed to claim interface {interface_num}: {e}"))
                })?;

                let ieee1284_id = read_ieee1284_id(&handle, interface_num).ok();
                let info = DeviceInfo {
                    name: format!(
                        "HP USB Printer {:04x}:{:04x}",
                        desc.vendor_id(),
                        desc.product_id()
                    ),
                    vendor_id: desc.vendor_id(),
                    product_id: desc.product_id(),
                    ieee1284_id,
                };
                return Ok(Self {
                    handle: Mutex::new(handle),
                    interface_num,
                    out_endpoint,
                    info,
                    detached_kernel,
                });
            }

            Err(TransportError::DeviceNotFound)
        }
    }

    /// Hot-plug resilient USB transport for background daemons (macOS LaunchAgent).
    /// Opens the M1136P USB interface only for the duration of each print job,
    /// releases it immediately after so scanning/sleep/unplug work cleanly, and
    /// retries once after a short backoff on transient USB errors.
    pub struct ReconnectingUsbTransport {
        lock: Mutex<()>,
    }

    impl ReconnectingUsbTransport {
        pub fn new() -> Self {
            Self {
                lock: Mutex::new(()),
            }
        }
    }

    impl Default for ReconnectingUsbTransport {
        fn default() -> Self {
            Self::new()
        }
    }

    impl PrinterTransport for ReconnectingUsbTransport {
        fn device_info(&self) -> Result<DeviceInfo> {
            Ok(DeviceInfo {
                name: "HP LaserJet Professional M1136 MFP (on-demand USB)".into(),
                vendor_id: HP_VENDOR_ID,
                product_id: HP_M1136_PRODUCT_ID,
                ieee1284_id: None,
            })
        }

        fn send_job(&self, data: &[u8]) -> Result<()> {
            let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            let mut last_err = None;
            for attempt in 0..2 {
                match UsbTransport::open_first_hp().and_then(|t| t.send_job(data)) {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        last_err = Some(e);
                        if attempt == 0 {
                            std::thread::sleep(Duration::from_millis(300));
                        }
                    }
                }
            }
            Err(last_err.unwrap_or(TransportError::DeviceNotFound))
        }
    }

    impl PrinterTransport for UsbTransport {
        fn device_info(&self) -> Result<DeviceInfo> {
            Ok(self.info.clone())
        }

        fn send_job(&self, data: &[u8]) -> Result<()> {
            let handle = self
                .handle
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for chunk in data.chunks(BULK_CHUNK_SIZE) {
                let mut written = 0usize;
                while written < chunk.len() {
                    let n = handle
                        .write_bulk(self.out_endpoint, &chunk[written..], USB_TIMEOUT)
                        .map_err(|e| TransportError::Usb(format!("bulk write failed: {e}")))?;
                    if n == 0 {
                        return Err(TransportError::Usb(
                            "USB bulk write stalled (0 bytes written)".into(),
                        ));
                    }
                    written += n;
                }
            }
            Ok(())
        }
    }

    impl Drop for UsbTransport {
        fn drop(&mut self) {
            if let Ok(handle) = self.handle.get_mut() {
                let _ = handle.release_interface(self.interface_num);
                if self.detached_kernel {
                    let _ = handle.attach_kernel_driver(self.interface_num);
                }
            }
        }
    }

    fn find_printer_bulk_out(dev: &rusb::Device<Context>) -> Option<(u8, u8)> {
        let cfg = dev.active_config_descriptor().ok()?;
        for iface in cfg.interfaces() {
            for desc in iface.descriptors() {
                if desc.class_code() == USB_CLASS_PRINTER
                    && desc.sub_class_code() == USB_SUBCLASS_PRINTER
                {
                    for ep in desc.endpoint_descriptors() {
                        if ep.direction() == Direction::Out
                            && ep.transfer_type() == TransferType::Bulk
                        {
                            return Some((desc.interface_number(), ep.address()));
                        }
                    }
                }
            }
        }
        None
    }

    fn read_ieee1284_id(handle: &DeviceHandle<Context>, iface: u8) -> Result<String> {
        let mut buf = [0u8; 1024];
        let n = handle
            .read_control(
                0xA1,
                0x00,
                0,
                iface as u16,
                &mut buf,
                Duration::from_secs(2),
            )
            .map_err(|e| TransportError::Usb(e.to_string()))?;
        Ok(parse_ieee1284_id_response(&buf, n))
    }
}
