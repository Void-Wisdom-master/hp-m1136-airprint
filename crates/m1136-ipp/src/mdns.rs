//! mDNS-SD / Bonjour advertiser exposing `_ipp._tcp.local.` for macOS AirPrint discovery.

use mdns_sd::{ServiceDaemon, ServiceInfo};
use std::collections::HashMap;
use tracing::info;

pub struct MdnsHandle {
    daemon: ServiceDaemon,
    fullname: String,
}

impl MdnsHandle {
    pub fn advertise(printer_name: &str, host_ip: &str, port: u16) -> crate::Result<Self> {
        let daemon = ServiceDaemon::new()
            .map_err(|e| crate::IppError::Mdns(format!("failed to start mDNS daemon: {e}")))?;

        let service_type = "_ipp._tcp.local.";
        let hostname = format!("{}.local.", sanitize_host(printer_name));

        let mut props = HashMap::new();
        props.insert("txtvers".into(), "1".into());
        props.insert("qtotal".into(), "1".into());
        props.insert("rp".into(), "ipp/print".into());
        props.insert("ty".into(), "HP LaserJet Professional M1136 MFP".into());
        props.insert("product".into(), "(HP LaserJet Professional M1136 MFP)".into());
        props.insert("note".into(), "User-space Rust IPP Everywhere bridge".into());
        props.insert("pdl".into(), "image/pwg-raster,application/octet-stream".into());
        props.insert("Color".into(), "F".into());
        props.insert("Duplex".into(), "F".into());
        props.insert("Copies".into(), "T".into());

        let service_info = ServiceInfo::new(
            service_type,
            printer_name,
            &hostname,
            host_ip,
            port,
            props,
        )
        .map_err(|e| crate::IppError::Mdns(format!("invalid mDNS service info: {e}")))?;

        let fullname = service_info.get_fullname().to_string();
        daemon
            .register(service_info)
            .map_err(|e| crate::IppError::Mdns(format!("failed to register mDNS service: {e}")))?;

        info!(%fullname, %host_ip, port, "registered Bonjour/AirPrint mDNS service");
        Ok(Self { daemon, fullname })
    }
}

impl Drop for MdnsHandle {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

fn sanitize_host(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() {
        "hp-m1136".into()
    } else {
        trimmed.to_string()
    }
}
