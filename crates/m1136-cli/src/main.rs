use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use m1136_ipp::{build_router, AppState, MdnsHandle};
use m1136_protocol::zjs::{chunk_type_name, item_id_name, ItemValue};
use m1136_protocol::{decode_pbm, decode_stream, encode_document, M1136Profile};
use m1136_usb::{probe_usb_printers, send_raw_to_first_usb_printer, FileDumpTransport};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use tracing::{info, warn};

#[derive(Parser)]
#[command(
    name = "m1136-airprint",
    about = "Safe user-space Rust IPP Everywhere / AirPrint bridge for HP LaserJet Pro M1136/M1136P"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Inspect a raw PJL/ZjStream capture or encoded .zjs job
    Inspect {
        /// Path to raw .bin or .zjs file
        file: PathBuf,
    },

    /// Encode a PBM (P1/P4) monochrome bitmap into an M1136 ZjStream (.zjs) job
    Encode {
        /// Input PBM file path
        input: PathBuf,
        /// Output .zjs file path
        #[arg(short, long)]
        output: PathBuf,
    },

    /// Probe connected HP USB Printer Class devices (read-only)
    Probe,

    /// Replay a raw capture file directly to the first HP USB printer Bulk-OUT endpoint
    Replay {
        /// Path to raw capture file (e.g., sample.bin)
        file: PathBuf,
    },

    /// Run the local user-space IPP Everywhere / AirPrint server
    Serve {
        /// Bind IP address (defaults to loopback for safety on macOS)
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        /// HTTP/IPP listen port
        #[arg(long, default_value_t = 8631)]
        port: u16,
        /// Bonjour / AirPrint printer display name
        #[arg(long, default_value = "HP-LaserJet-M1136-Rust")]
        name: String,
        /// Write encoded jobs to this directory instead of sending over USB
        #[arg(long)]
        dump_dir: Option<PathBuf>,
        /// Disable Bonjour/mDNS advertisement
        #[arg(long)]
        no_mdns: bool,
        /// Explicitly allow binding to a non-loopback address (disabled by default for security)
        #[arg(long)]
        allow_non_loopback: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Inspect { file } => cmd_inspect(&file)?,
        Commands::Encode { input, output } => cmd_encode(&input, &output)?,
        Commands::Probe => cmd_probe()?,
        Commands::Replay { file } => cmd_replay(&file)?,
        Commands::Serve {
            bind,
            port,
            name,
            dump_dir,
            no_mdns,
            allow_non_loopback,
        } => cmd_serve(&bind, port, &name, dump_dir, no_mdns, allow_non_loopback).await?,
    }

    Ok(())
}

fn cmd_inspect(file: &PathBuf) -> Result<()> {
    let data = std::fs::read(file)
        .with_context(|| format!("failed to read input file {}", file.display()))?;
    let stream = decode_stream(&data).context("failed to decode ZjStream")?;

    println!("File:       {}", file.display());
    println!("Total size: {} bytes", data.len());
    println!("Endianness: {:?} ({})", stream.endianness, String::from_utf8_lossy(stream.endianness.magic()));
    println!("PJL header: {} bytes", stream.pjl_header.len());
    if !stream.pjl_header.is_empty() {
        for line in String::from_utf8_lossy(&stream.pjl_header).lines() {
            println!("  | {}", line.replace('\x1b', "<ESC>"));
        }
    }

    println!("Chunks ({}):", stream.chunks.len());
    for (i, c) in stream.chunks.iter().enumerate() {
        println!(
            "  [{i:02}] @0x{:06x} {:<16} size={} items={} sig=0x{:04x} payload={}",
            c.offset,
            chunk_type_name(c.chunk_type),
            c.size,
            c.item_count,
            c.signature,
            c.payload_len
        );
        for it in &c.items {
            let val_str = match &it.value {
                ItemValue::U32(v) => format!("{v} (0x{v:x})"),
                ItemValue::I32(v) => format!("{v}"),
                ItemValue::Bytes(b) => format!("{} bytes", b.len()),
            };
            println!(
                "       - {} (0x{:02x}) = {}",
                item_id_name(it.id),
                it.id,
                val_str
            );
        }
        if let Some(bih) = &c.jbig_bih {
            println!(
                "       - JBIG BIH: dl={} d={} p={} xd={} yd={} l0={} mx={} my={} order=0x{:02x} options=0x{:02x}",
                bih.dl, bih.d, bih.p, bih.xd, bih.yd, bih.l0, bih.mx, bih.my, bih.order, bih.options
            );
        }
    }

    println!("PJL footer: {} bytes", stream.pjl_footer.len());
    if !stream.pjl_footer.is_empty() {
        for line in String::from_utf8_lossy(&stream.pjl_footer).lines() {
            println!("  | {}", line.replace('\x1b', "<ESC>"));
        }
    }
    Ok(())
}

fn cmd_encode(input: &PathBuf, output: &PathBuf) -> Result<()> {
    let pbm_bytes = std::fs::read(input)
        .with_context(|| format!("failed to read PBM {}", input.display()))?;
    let bmp = decode_pbm(&pbm_bytes).context("failed to decode PBM image")?;
    let profile = M1136Profile::default();
    let encoded = encode_document(&[bmp], &profile).context("failed to encode ZjStream")?;
    std::fs::write(output, &encoded)
        .with_context(|| format!("failed to write {}", output.display()))?;
    println!("Encoded {} bytes -> {}", encoded.len(), output.display());
    Ok(())
}

fn cmd_probe() -> Result<()> {
    let found = probe_usb_printers()?;
    if found.is_empty() {
        println!("No HP USB Printer Class devices detected.");
    } else {
        for d in found {
            println!(
                "- {} (VID={:04x} PID={:04x})",
                d.name, d.vendor_id, d.product_id
            );
            if let Some(id) = d.ieee1284_id {
                println!("  IEEE 1284 ID: {id}");
            }
        }
    }
    Ok(())
}

fn cmd_replay(file: &PathBuf) -> Result<()> {
    let data = std::fs::read(file)
        .with_context(|| format!("failed to read capture file {}", file.display()))?;
    let dev = send_raw_to_first_usb_printer(&data)?;
    println!("Sent {} bytes to {} ({:04x}:{:04x})", data.len(), dev.name, dev.vendor_id, dev.product_id);
    Ok(())
}

async fn cmd_serve(
    bind: &str,
    port: u16,
    name: &str,
    dump_dir: Option<PathBuf>,
    no_mdns: bool,
    allow_non_loopback: bool,
) -> Result<()> {
    let bind_ip: IpAddr = bind
        .parse()
        .with_context(|| format!("invalid bind IP address {bind}"))?;
    if !bind_ip.is_loopback() && !allow_non_loopback {
        anyhow::bail!(
            "refusing to bind to non-loopback address {bind_ip} for security (use 127.0.0.1 or pass --allow-non-loopback)"
        );
    }

    let transport: Box<dyn m1136_usb::PrinterTransport> = if let Some(dir) = dump_dir {
        info!(dir = %dir.display(), "running in safe FileDump mode (no USB access)");
        Box::new(FileDumpTransport::new(dir)?)
    } else {
        #[cfg(feature = "usb")]
        {
            info!("using on-demand reconnecting HP M1136P USB transport");
            Box::new(m1136_usb::usb_impl::ReconnectingUsbTransport::new())
        }
        #[cfg(not(feature = "usb"))]
        {
            let fallback = PathBuf::from("./m1136-jobs");
            warn!(
                dir = %fallback.display(),
                "built without `--features usb`, falling back to FileDump mode"
            );
            Box::new(FileDumpTransport::new(fallback)?)
        }
    };

    let printer_uri = format!("ipp://{bind_ip}:{port}/ipp/print");
    let state = AppState::new(
        printer_uri.clone(),
        name.to_string(),
        M1136Profile::default(),
        transport,
    );

    let _mdns = if no_mdns {
        None
    } else {
        match MdnsHandle::advertise(name, bind, port) {
            Ok(h) => Some(h),
            Err(e) => {
                warn!(error = %e, "mDNS advertisement failed; server will still accept direct IPP connections");
                None
            }
        }
    };

    let addr = SocketAddr::new(bind_ip, port);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!(%addr, %printer_uri, "HP M1136 IPP Everywhere server listening");
    axum::serve(listener, build_router(state)).await?;
    Ok(())
}
