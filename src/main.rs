use anyhow::Result;
use clap::Parser;
use netbork::config::AppConfig;
use netbork::state::AppState;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(
    name = "netbork",
    version,
    about = "NetBork — Ultrafast standalone portable multi-protocol File, DNS, DHCP/ProxyDHCP & Linux/Windows NetBoot server"
)]
struct Cli {
    /// Path to TOML configuration file
    #[arg(short, long, default_value = "netbork.toml")]
    config: PathBuf,

    /// Override Web UI listening port
    #[arg(long)]
    ui_port: Option<u16>,

    /// Override HTTP/WebDAV file server port
    #[arg(long)]
    http_port: Option<u16>,

    /// Override primary file storage root directory
    #[arg(short, long)]
    root: Option<PathBuf>,

    /// Override advertised LAN IP address
    #[arg(long)]
    ip: Option<String>,

    /// Run built-in live UDP DHCP OFFER/ACK speed benchmark with N unique clients and exit
    #[arg(long, num_args = 0..=1, default_missing_value = "5000")]
    bench_dhcp: Option<usize>,

    /// Do not automatically open the Web Dashboard in the default browser on startup
    #[arg(long)]
    no_browser: bool,
}

fn open_browser(url: &str) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("netbork=info,warn")),
        )
        .with_target(false)
        .init();

    netbork::net_utils::raise_fd_limit();

    let cli = Cli::parse();

    if let Some(clients) = cli.bench_dhcp {
        println!("\n⚡ Running NetBork Ultrafast DHCPv4 Benchmark ({} unique clients)...", clients);
        let rep = netbork::protocols::dhcp::run_dhcp_benchmark(clients).await?;
        println!("╔══════════════════════════════════════════════════════════════════╗");
        println!("║  NetBork DHCPv4 Benchmark Results                                 ║");
        println!("╠══════════════════════════════════════════════════════════════════╣");
        println!("║  Unique Clients        : {:<39} ║", rep.clients);
        println!("║  OFFERs / ACKs OK      : {} / {:<32} ║", rep.offers_ok, rep.acks_ok);
        println!("║  Engine Core Speed     : {:<39} ║", format!("{:.0} offers/sec (zero-alloc)", rep.in_process_ops_per_sec));
        println!("║  Live UDP OFFER Rate   : {:<39} ║", format!("{:.0} offers/sec (1-client RTT)", rep.udp_offers_per_sec));
        println!("║  Live UDP Full DORA    : {:<39} ║", format!("{:.0} leases/sec", rep.udp_dora_per_sec));
        println!("║  UDP OFFER Latency     : min {:.1} µs | p50 {:.1} µs | p95 {:.1} µs | p99 {:.1} µs", rep.min_us, rep.p50_us, rep.p95_us, rep.p99_us);
        println!("╚══════════════════════════════════════════════════════════════════╝\n");
        return Ok(());
    }

    let mut cfg = AppConfig::load_or_create(&cli.config)?;

    let mut modified = false;
    if let Some(p) = cli.ui_port {
        cfg.web_ui.port = p;
        modified = true;
    }
    if let Some(p) = cli.http_port {
        cfg.http_files.port = p;
        modified = true;
    }
    if let Some(r) = cli.root {
        let s = r.to_string_lossy().into_owned();
        cfg.general.root_dir = s.clone();
        cfg.http_files.root_dir = s.clone();
        cfg.ftp.root_dir = s;
        modified = true;
    }
    if let Some(ip) = cli.ip {
        cfg.general.advertise_ip = ip.clone();
        cfg.dhcp.server_ip = ip.clone();
        cfg.ftp.pasv_advertise_ip = ip;
        modified = true;
    }
    cfg.ensure_directories()?;
    if modified {
        cfg.save(&cli.config)?;
    }

    let state = AppState::new(cli.config.clone(), cfg.clone());
    AppState::spawn_metrics_ticker(state.clone());

    println!();
    println!("╔══════════════════════════════════════════════════════════════════╗");
    println!("║   ⚡ NetBork v{} — Ultrafast Portable Networking Suite          ║", env!("CARGO_PKG_VERSION"));
    println!("╠══════════════════════════════════════════════════════════════════╣");
    println!("║  Web Dashboard : http://{}:{:<39} ║", cfg.general.advertise_ip, cfg.web_ui.port);
    println!("║  Local Access  : http://127.0.0.1:{:<31} ║", cfg.web_ui.port);
    println!("║  HTTP + WebDAV : http://{}:{:<39} ║", cfg.general.advertise_ip, cfg.http_files.port);
    println!("║  iPXE Boot URL : {}/netboot/boot.ipxe", cfg.effective_http_base_url());
    println!("║  Config File   : {}", cli.config.display());
    println!("╚══════════════════════════════════════════════════════════════════╝");
    println!();

    // Start all enabled protocol services concurrently
    state.supervisor.start_enabled_services(state.clone()).await;

    // Automatically open the Web Dashboard in the default browser once the UI listener is ready
    if !cli.no_browser {
        let host = if cfg.web_ui.bind_ip == "0.0.0.0" || cfg.web_ui.bind_ip == "::" {
            "127.0.0.1".to_string()
        } else {
            cfg.web_ui.bind_ip.clone()
        };
        let port = cfg.web_ui.port;
        let scheme = if cfg.web_ui.tls_enabled { "https" } else { "http" };
        let url = format!("{}://{}:{}", scheme, host, port);
        tokio::spawn(async move {
            let probe_addr = format!("{}:{}", host, port);
            for _ in 0..30 {
                if tokio::net::TcpStream::connect(&probe_addr).await.is_ok() {
                    open_browser(&url);
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        });
    }

    // Run Admin Web UI + REST/WS server alongside graceful Ctrl-C shutdown
    let ui_state = state.clone();
    tokio::select! {
        res = netbork::web::run_admin_web_ui(ui_state) => {
            if let Err(e) = res {
                tracing::error!("Admin Web UI exited with error: {:#}", e);
            }
        }
        _ = tokio::signal::ctrl_c() => {
            println!("\nShutting down NetBork gracefully...");
            state.supervisor.stop_all(&state).await;
        }
    }

    Ok(())
}
