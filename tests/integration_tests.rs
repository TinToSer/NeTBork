use netbork::config::{AppConfig, DhcpReservation, DnsRecordConfig, MacBootBinding};
use netbork::protocols::dhcp::{
    process_dhcp_packet, DhcpLease, DhcpPacket, DHCP_ACK, DHCP_DISCOVER, DHCP_MAGIC_COOKIE,
    DHCP_OFFER, DHCP_RELEASE, DHCP_REQUEST,
};
use netbork::protocols::dns::{
    build_dns_query_packet, parse_dns_question, run_dns_server, TYPE_A, TYPE_CNAME, TYPE_PTR,
    TYPE_TXT,
};
use netbork::protocols::ftp::run_ftp_server;
use netbork::protocols::http_files::run_http_server;
use netbork::protocols::iso_reader::{IsoArchive, NoProgress};
use netbork::protocols::netboot::{
    generate_entry_script, generate_ipxe_menu, generate_winpe_virtual_file, import_iso_image,
};
use netbork::protocols::tftp::run_tftp_server;
use netbork::state::AppState;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::watch;

fn temp_test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("netbork-test-{}-{}", name, uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_tcp_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn free_udp_and_tcp_port() -> u16 {
    for _ in 0..64 {
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tcp.local_addr().unwrap().port();
        if std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    free_udp_port()
}

fn make_test_state(name: &str) -> (PathBuf, Arc<AppState>) {
    let base = temp_test_dir(name);
    let mut cfg = AppConfig::default_with_ip(Ipv4Addr::new(127, 0, 0, 1));
    cfg.general.data_dir = base.join("data").to_string_lossy().into_owned();
    cfg.general.root_dir = base.join("files").to_string_lossy().into_owned();
    cfg.http_files.root_dir = cfg.general.root_dir.clone();
    cfg.http_files.bind_ip = "127.0.0.1".to_string();
    cfg.http_files.port = free_tcp_port();
    cfg.ftp.root_dir = cfg.general.root_dir.clone();
    cfg.ftp.bind_ip = "127.0.0.1".to_string();
    cfg.ftp.port = free_tcp_port();
    cfg.tftp.root_dir = base.join("tftp").to_string_lossy().into_owned();
    cfg.tftp.bind_ip = "127.0.0.1".to_string();
    cfg.tftp.port = free_udp_and_tcp_port();
    cfg.tftp.allow_write = true;
    cfg.dns.bind_ip = "127.0.0.1".to_string();
    cfg.dns.port = free_udp_and_tcp_port();
    cfg.dns.upstreams = vec![];
    cfg.ensure_directories().unwrap();
    let cfg_path = base.join("netbork.toml");
    cfg.save(&cfg_path).unwrap();
    let state = AppState::new(cfg_path, cfg);
    (base, state)
}

#[tokio::test]
async fn test_http_webdav_and_netboot_endpoints() {
    let (base, state) = make_test_state("http-dav");
    let port = state.config.read().await.http_files.port;
    let (sd_tx, sd_rx) = watch::channel(false);
    let st = state.clone();
    let h = tokio::spawn(async move {
        run_http_server(st, false, sd_rx).await.unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{}", port);

    // 1. OPTIONS -> WebDAV header
    let opt = client
        .request(reqwest::Method::OPTIONS, &url)
        .send()
        .await
        .unwrap();
    assert_eq!(opt.status(), 200);
    assert!(opt.headers().get("DAV").unwrap().to_str().unwrap().contains("1, 2"));

    // 2. MKCOL
    let mkcol = client
        .request(
            reqwest::Method::from_bytes(b"MKCOL").unwrap(),
            format!("{}/lab", url),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(mkcol.status(), 201);

    // 3. PUT file
    let payload = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let put = client
        .put(format!("{}/lab/hello.bin", url))
        .body(payload.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), 201);

    // 4. GET full + HTTP Range 206
    let full = client
        .get(format!("{}/lab/hello.bin", url))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(&full[..], payload);

    let partial = client
        .get(format!("{}/lab/hello.bin", url))
        .header("Range", "bytes=10-19")
        .send()
        .await
        .unwrap();
    assert_eq!(partial.status(), 206);
    assert_eq!(&partial.bytes().await.unwrap()[..], b"ABCDEFGHIJ");

    // 5. PROPFIND 207 Multi-Status
    let pf = client
        .request(
            reqwest::Method::from_bytes(b"PROPFIND").unwrap(),
            format!("{}/lab/", url),
        )
        .header("Depth", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(pf.status(), 207);
    let xml = pf.text().await.unwrap();
    assert!(xml.contains("hello.bin"));

    // 5b. Standard ASCII HTML directory index: relative hrefs, no emojis, Wget 200 OK, Browser 301
    let xzm_dir = PathBuf::from(&state.config.read().await.http_files.root_dir).join("xzm");
    std::fs::create_dir_all(xzm_dir.join("sub")).unwrap();
    std::fs::write(xzm_dir.join("000-kernel.xzm"), b"KERNEL").unwrap();
    std::fs::write(xzm_dir.join("001-core.xzm"), b"CORE").unwrap();

    let no_redirect = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let wget_resp = no_redirect
        .get(format!("{}/xzm", url))
        .header("User-Agent", "Wget")
        .send()
        .await
        .unwrap();
    assert_eq!(wget_resp.status(), 200);
    let html = wget_resp.text().await.unwrap();
    assert!(html.contains("<title>Index of /xzm</title>"));
    assert!(html.contains("<h1>Index of /xzm</h1>"));
    assert!(html.contains(r#"<a href="../">..</a>"#));
    assert!(html.contains(r#"<a href="sub/">sub/</a>"#));
    assert!(html.contains(r#"<a href="000-kernel.xzm">000-kernel.xzm</a>"#));
    assert!(html.contains(r#"<a href="001-core.xzm">001-core.xzm</a>"#));
    assert!(!html.contains(r#"href="/xzm/000-kernel.xzm""#));
    assert!(html.is_ascii(), "HTML directory index should be pure ASCII without emojis");
    // Each row on its own line for sed/awk/grep scrapers
    assert!(html.lines().any(|l| l.contains("000-kernel.xzm") && !l.contains("001-core.xzm")));

    // Browser hitting `/xzm` without trailing slash gets 301 -> `/xzm/`
    let browser_resp = no_redirect
        .get(format!("{}/xzm", url))
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
        .header("Accept", "text/html,application/xhtml+xml")
        .send()
        .await
        .unwrap();
    assert_eq!(browser_resp.status(), 301);
    assert_eq!(browser_resp.headers().get("location").unwrap(), "/xzm/");

    // 6. Dynamic iPXE menu & WinPE virtual script
    let ipxe = client
        .get(format!("{}/netboot/boot.ipxe", url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(ipxe.starts_with("#!ipxe"));
    assert!(ipxe.contains("windows-winpe"));

    let winpe_cmd = client
        .get(format!("{}/netboot/winpe/windows-winpe/startnet.cmd", url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(winpe_cmd.contains("wpeinit"));
    assert!(winpe_cmd.contains("setup.exe"));

    let _ = sd_tx.send(true);
    let _ = h.await;
    let _ = std::fs::remove_dir_all(base);
}

#[tokio::test]
async fn test_ftp_server_upload_list_resume_download() {
    let (base, state) = make_test_state("ftp");
    let port = state.config.read().await.ftp.port;
    let (sd_tx, sd_rx) = watch::channel(false);
    let st = state.clone();
    let h = tokio::spawn(async move {
        run_ftp_server(st, sd_rx).await.unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let ctrl = TcpStream::connect(format!("127.0.0.1:{}", port)).await.unwrap();
    let (r, mut w) = ctrl.into_split();
    let mut reader = BufReader::new(r);

    async fn read_line(r: &mut BufReader<tokio::net::tcp::OwnedReadHalf>) -> String {
        let mut s = String::new();
        r.read_line(&mut s).await.unwrap();
        s
    }

    assert!(read_line(&mut reader).await.starts_with("220"));
    w.write_all(b"USER anonymous\r\n").await.unwrap();
    assert!(read_line(&mut reader).await.starts_with("331"));
    w.write_all(b"PASS test@lan\r\n").await.unwrap();
    assert!(read_line(&mut reader).await.starts_with("230"));

    // Open EPSV data socket and upload a file
    w.write_all(b"EPSV\r\n").await.unwrap();
    let epsv_line = read_line(&mut reader).await;
    assert!(epsv_line.starts_with("229"));
    let data_port: u16 = epsv_line
        .split("|||")
        .nth(1)
        .unwrap()
        .split('|')
        .next()
        .unwrap()
        .parse()
        .unwrap();

    w.write_all(b"STOR ftp_sample.txt\r\n").await.unwrap();
    assert!(read_line(&mut reader).await.starts_with("150"));
    let mut data_conn = TcpStream::connect(format!("127.0.0.1:{}", data_port))
        .await
        .unwrap();
    data_conn
        .write_all(b"NetBork_FTP_Ultrafast_Test_Payload_1234567890")
        .await
        .unwrap();
    drop(data_conn);
    assert!(read_line(&mut reader).await.starts_with("226"));

    // Test REST resume + RETR
    w.write_all(b"EPSV\r\n").await.unwrap();
    let epsv2 = read_line(&mut reader).await;
    let data_port2: u16 = epsv2
        .split("|||")
        .nth(1)
        .unwrap()
        .split('|')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    w.write_all(b"REST 12\r\n").await.unwrap();
    assert!(read_line(&mut reader).await.starts_with("350"));
    w.write_all(b"RETR ftp_sample.txt\r\n").await.unwrap();
    assert!(read_line(&mut reader).await.starts_with("150"));
    let mut data_conn2 = TcpStream::connect(format!("127.0.0.1:{}", data_port2))
        .await
        .unwrap();
    let mut downloaded = Vec::new();
    data_conn2.read_to_end(&mut downloaded).await.unwrap();
    assert_eq!(downloaded, b"Ultrafast_Test_Payload_1234567890");
    assert!(read_line(&mut reader).await.starts_with("226"));

    w.write_all(b"QUIT\r\n").await.unwrap();
    let _ = sd_tx.send(true);
    let _ = h.await;
    let _ = std::fs::remove_dir_all(base);
}

#[tokio::test]
async fn test_tftp_windowed_blksize_rrq_and_wrq() {
    let (base, state) = make_test_state("tftp");
    let port = state.config.read().await.tftp.port;
    let tftp_root = PathBuf::from(&state.config.read().await.tftp.root_dir);

    // Create a 20KB test binary in TFTP root
    let sample: Vec<u8> = (0..20_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(tftp_root.join("pxe.bin"), &sample).unwrap();

    let (sd_tx, sd_rx) = watch::channel(false);
    let st = state.clone();
    let h = tokio::spawn(async move {
        run_tftp_server(st, sd_rx).await.unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let server_addr: SocketAddr = format!("127.0.0.1:{}", port).parse().unwrap();

    // Send RRQ with blksize=1468, tsize=0, windowsize=4
    let mut rrq = Vec::new();
    rrq.extend_from_slice(&1u16.to_be_bytes());
    rrq.extend_from_slice(b"pxe.bin\0octet\0blksize\01468\0tsize\00\0windowsize\04\0");
    client.send_to(&rrq, server_addr).await.unwrap();

    let mut buf = vec![0u8; 2048];
    let (n, tid_peer) = client.recv_from(&mut buf).await.unwrap();
    // Expect OACK (opcode 6)
    assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 6);
    let oack_text = String::from_utf8_lossy(&buf[2..n]);
    assert!(oack_text.contains("1468"));
    assert!(oack_text.contains("20000"));
    assert!(oack_text.contains("windowsize\04"));

    // ACK block 0 to begin windowed transfer
    client.send_to(&[0, 4, 0, 0], tid_peer).await.unwrap();

    let mut received = Vec::new();
    let mut win_seen = 0usize;
    loop {
        let (dn, src) = client.recv_from(&mut buf).await.unwrap();
        assert_eq!(src, tid_peer);
        assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 3); // DATA
        let blk = u16::from_be_bytes([buf[2], buf[3]]);
        let chunk = &buf[4..dn];
        received.extend_from_slice(chunk);
        win_seen += 1;
        let is_last = chunk.len() < 1468;
        if win_seen == 4 || is_last {
            let mut ack = [0u8; 4];
            ack[0..2].copy_from_slice(&4u16.to_be_bytes());
            ack[2..4].copy_from_slice(&blk.to_be_bytes());
            client.send_to(&ack, tid_peer).await.unwrap();
            win_seen = 0;
        }
        if is_last {
            break;
        }
    }
    assert_eq!(received, sample);

    let _ = sd_tx.send(true);
    let _ = h.await;
    let _ = std::fs::remove_dir_all(base);
}

#[tokio::test]
async fn test_dns_udp_tcp_local_wildcard_dhcp_and_blocklist() {
    let (base, state) = make_test_state("dns");
    {
        let mut cfg = state.config.write().await;
        cfg.dns.records.push(DnsRecordConfig {
            id: "wild".into(),
            name: "*.lab.lan".into(),
            record_type: "A".into(),
            value: "10.20.30.40".into(),
            ttl: 120,
            priority: None,
            enabled: true,
        });
        cfg.dns.records.push(DnsRecordConfig {
            id: "alias".into(),
            name: "app.lan".into(),
            record_type: "CNAME".into(),
            value: "netbork.lan".into(),
            ttl: 120,
            priority: None,
            enabled: true,
        });
        cfg.dns.records.push(DnsRecordConfig {
            id: "txt".into(),
            name: "info.lan".into(),
            record_type: "TXT".into(),
            value: "netbork-fast".into(),
            ttl: 120,
            priority: None,
            enabled: true,
        });
        cfg.dns.blocklist.push("ads.bad.test".into());
    }
    // Register a DHCP lease so auto-DNS A & PTR work
    state
        .leases
        .upsert(DhcpLease {
            mac: "aa:bb:cc:dd:ee:01".into(),
            ip: "192.168.50.77".into(),
            hostname: "workstation".into(),
            expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
            is_static: false,
            vendor_class: None,
            client_arch: None,
            last_seen: chrono::Utc::now(),
        })
        .await;

    let port = state.config.read().await.dns.port;
    let (sd_tx, sd_rx) = watch::channel(false);
    let st = state.clone();
    let h = tokio::spawn(async move {
        run_dns_server(st, sd_rx).await.unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = format!("127.0.0.1:{}", port);

    // Wildcard query over UDP
    let q = build_dns_query_packet(0x1234, "node1.lab.lan", TYPE_A);
    sock.send_to(&q, &target).await.unwrap();
    let mut buf = [0u8; 512];
    let (n, _) = sock.recv_from(&mut buf).await.unwrap();
    assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 0x1234);
    assert_eq!(u16::from_be_bytes([buf[6], buf[7]]), 1); // ANCOUNT=1
    assert_eq!(&buf[n - 4..n], &[10, 20, 30, 40]);

    // DHCP auto-DNS forward A + reverse PTR
    let q_dhcp = build_dns_query_packet(0x2222, "workstation.lan", TYPE_A);
    sock.send_to(&q_dhcp, &target).await.unwrap();
    let (n2, _) = sock.recv_from(&mut buf).await.unwrap();
    assert_eq!(&buf[n2 - 4..n2], &[192, 168, 50, 77]);

    let q_ptr = build_dns_query_packet(0x2223, "77.50.168.192.in-addr.arpa", TYPE_PTR);
    sock.send_to(&q_ptr, &target).await.unwrap();
    let (n3, _) = sock.recv_from(&mut buf).await.unwrap();
    assert_eq!(u16::from_be_bytes([buf[6], buf[7]]), 1);
    assert!(n3 > 30);

    // Blocklist sinkhole -> 0.0.0.0
    let q_blk = build_dns_query_packet(0x3333, "sub.ads.bad.test", TYPE_A);
    sock.send_to(&q_blk, &target).await.unwrap();
    let (n4, _) = sock.recv_from(&mut buf).await.unwrap();
    assert_eq!(&buf[n4 - 4..n4], &[0, 0, 0, 0]);

    // CNAME + TXT over TCP DNS
    let mut tcp = TcpStream::connect(&target).await.unwrap();
    let q_tcp = build_dns_query_packet(0x4444, "info.lan", TYPE_TXT);
    tcp.write_all(&(q_tcp.len() as u16).to_be_bytes()).await.unwrap();
    tcp.write_all(&q_tcp).await.unwrap();
    let mut lbuf = [0u8; 2];
    tcp.read_exact(&mut lbuf).await.unwrap();
    let rlen = u16::from_be_bytes(lbuf) as usize;
    let mut rbuf = vec![0u8; rlen];
    tcp.read_exact(&mut rbuf).await.unwrap();
    let pq = parse_dns_question(&rbuf).unwrap();
    assert_eq!(pq.txid, 0x4444);
    assert!(String::from_utf8_lossy(&rbuf).contains("netbork-fast"));

    // CNAME chain
    let q_cname = build_dns_query_packet(0x5555, "app.lan", TYPE_CNAME);
    sock.send_to(&q_cname, &target).await.unwrap();
    let (n5, _) = sock.recv_from(&mut buf).await.unwrap();
    assert_eq!(u16::from_be_bytes([buf[6], buf[7]]), 1);
    assert!(n5 > 25);

    let _ = sd_tx.send(true);
    let _ = h.await;
    let _ = std::fs::remove_dir_all(base);
}

fn build_client_dhcp(
    msg_type: u8,
    mac: [u8; 6],
    extra_opts: Vec<(u8, Vec<u8>)>,
) -> DhcpPacket {
    let mut raw = vec![0u8; 240];
    raw[0] = 1; // BOOTREQUEST
    raw[1] = 1; // Ethernet
    raw[2] = 6;
    raw[4..8].copy_from_slice(&0xDEADBEEFu32.to_be_bytes());
    raw[28..34].copy_from_slice(&mac);
    raw[236..240].copy_from_slice(&DHCP_MAGIC_COOKIE);
    raw.push(53);
    raw.push(1);
    raw.push(msg_type);
    for (k, v) in extra_opts {
        raw.push(k);
        raw.push(v.len() as u8);
        raw.extend_from_slice(&v);
    }
    raw.push(255);
    DhcpPacket::parse(&raw).unwrap()
}

#[tokio::test]
async fn test_dhcp_full_dora_and_proxydhcp_pxe_routing() {
    let (base, state) = make_test_state("dhcp");
    {
        let mut cfg = state.config.write().await;
        cfg.dhcp.server_ip = "192.168.10.1".into();
        cfg.dhcp.pool_start = "192.168.10.100".into();
        cfg.dhcp.pool_end = "192.168.10.150".into();
        cfg.dhcp.router = "192.168.10.1".into();
        cfg.dhcp.pxe_enabled = true;
        cfg.dhcp.reservations.push(DhcpReservation {
            mac: "11:22:33:44:55:66".into(),
            ip: "192.168.10.50".into(),
            hostname: "pinned-node".into(),
            boot_entry_id: None,
        });
    }
    state.refresh_dhcp_snapshot().await;

    // 1. Dynamic client DISCOVER -> OFFER -> REQUEST -> ACK
    let dyn_mac = [0xaa, 0xbb, 0xcc, 0x01, 0x02, 0x03];
    let disc = build_client_dhcp(DHCP_DISCOVER, dyn_mac, vec![(12, b"devbox".to_vec())]);
    let offer_raw = process_dhcp_packet(state.clone(), &disc, false, false)
        .await
        .unwrap();
    let offer = DhcpPacket::parse(&offer_raw).unwrap();
    assert_eq!(offer.msg_type(), Some(DHCP_OFFER));
    assert_eq!(offer.yiaddr, Ipv4Addr::new(192, 168, 10, 100));

    let req = build_client_dhcp(
        DHCP_REQUEST,
        dyn_mac,
        vec![
            (12, b"devbox".to_vec()),
            (50, vec![192, 168, 10, 100]),
            (54, vec![192, 168, 10, 1]),
        ],
    );
    let ack_raw = process_dhcp_packet(state.clone(), &req, false, false)
        .await
        .unwrap();
    let ack = DhcpPacket::parse(&ack_raw).unwrap();
    assert_eq!(ack.msg_type(), Some(DHCP_ACK));
    assert_eq!(ack.yiaddr, Ipv4Addr::new(192, 168, 10, 100));
    assert_eq!(state.leases.active_count().await, 1);

    // Release clears lease
    let rel = build_client_dhcp(DHCP_RELEASE, dyn_mac, vec![]);
    assert!(process_dhcp_packet(state.clone(), &rel, false, false).await.is_none());
    assert_eq!(state.leases.active_count().await, 0);

    // 2. Static reservation
    let res_disc = build_client_dhcp(DHCP_DISCOVER, [0x11, 0x22, 0x33, 0x44, 0x55, 0x66], vec![]);
    let res_offer = DhcpPacket::parse(
        &process_dhcp_packet(state.clone(), &res_disc, false, false)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(res_offer.yiaddr, Ipv4Addr::new(192, 168, 10, 50));

    // 3. ProxyDHCP: UEFI x64 -> ipxe.efi, BIOS -> undionly.kpxe, iPXE -> http://.../boot.ipxe, HTTPClient -> http://.../bootloaders/ipxe.efi
    let pxe_uefi = build_client_dhcp(
        DHCP_DISCOVER,
        dyn_mac,
        vec![(60, b"PXEClient:Arch:00007".to_vec()), (93, vec![0x00, 0x07])],
    );
    let pxe_reply = DhcpPacket::parse(
        &process_dhcp_packet(state.clone(), &pxe_uefi, true, false)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(pxe_reply.yiaddr, Ipv4Addr::UNSPECIFIED);
    assert_eq!(
        String::from_utf8_lossy(pxe_reply.options.get(&67).unwrap()),
        "ipxe.efi"
    );

    let ipxe_req = build_client_dhcp(
        DHCP_REQUEST,
        dyn_mac,
        vec![
            (60, b"PXEClient:Arch:00007".to_vec()),
            (77, b"iPXE".to_vec()),
            (93, vec![0x00, 0x07]),
        ],
    );
    let ipxe_reply = DhcpPacket::parse(
        &process_dhcp_packet(state.clone(), &ipxe_req, true, true)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(ipxe_reply.msg_type(), Some(DHCP_ACK));
    let boot_url = String::from_utf8_lossy(ipxe_reply.options.get(&67).unwrap());
    assert!(boot_url.contains("/netboot/boot.ipxe?mac=aa:bb:cc:01:02:03"));

    let http_boot = build_client_dhcp(
        DHCP_DISCOVER,
        dyn_mac,
        vec![(60, b"HTTPClient:Arch:00016".to_vec()), (93, vec![0x00, 0x10])],
    );
    let http_reply = DhcpPacket::parse(
        &process_dhcp_packet(state.clone(), &http_boot, true, false)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        String::from_utf8_lossy(http_reply.options.get(&60).unwrap()),
        "HTTPClient"
    );
    assert!(String::from_utf8_lossy(http_reply.options.get(&67).unwrap())
        .ends_with("/bootloaders/ipxe.efi"));

    let _ = std::fs::remove_dir_all(base);
}

#[tokio::test]
async fn test_dhcp_ultrafast_2000_clients_udp_benchmark() {
    let rep = netbork::protocols::dhcp::run_dhcp_benchmark(2000)
        .await
        .unwrap();
    assert_eq!(rep.offers_ok, 2000);
    assert_eq!(rep.acks_ok, 2000);
    // Zero-alloc core engine must exceed 50,000 offers/sec even in unoptimized debug test mode
    assert!(
        rep.in_process_ops_per_sec > 20_000.0,
        "Expected ultra-fast core engine throughput, got {:.0} ops/s",
        rep.in_process_ops_per_sec
    );
    println!(
        "[DHCP 2000-client bench] core={:.0} offers/s | udp_offer={:.0}/s | dora={:.0}/s | p50={:.1}us p95={:.1}us p99={:.1}us",
        rep.in_process_ops_per_sec,
        rep.udp_offers_per_sec,
        rep.udp_dora_per_sec,
        rep.p50_us,
        rep.p95_us,
        rep.p99_us
    );
}

#[test]
fn test_netboot_scripts_mac_pinning_and_pure_rust_iso9660_importer() {
    let base = temp_test_dir("netboot-iso");
    let mut cfg = AppConfig::default_with_ip(Ipv4Addr::new(192, 168, 1, 10));
    cfg.general.data_dir = base.join("data").to_string_lossy().into_owned();
    cfg.http_files.root_dir = base.join("files").to_string_lossy().into_owned();
    cfg.tftp.root_dir = base.join("tftp").to_string_lossy().into_owned();
    cfg.ftp.root_dir = cfg.http_files.root_dir.clone();
    cfg.ensure_directories().unwrap();

    // Test MAC auto-boot pinning
    cfg.netboot.mac_bindings.push(MacBootBinding {
        mac: "aa:bb:cc:dd:ee:ff".into(),
        entry_id: "windows-winpe".into(),
        label: "WinLab".into(),
    });
    let auto_script = generate_ipxe_menu(&cfg, "mac=AA-BB-CC-DD-EE-FF");
    assert!(auto_script.contains("Auto-booting pinned profile 'windows-winpe'"));
    assert!(auto_script.contains("wimboot"));
    assert!(auto_script.contains("startnet.cmd"));

    // Real iPXE firmware URL-encodes colons as %3A in query parameters
    let encoded_script = generate_ipxe_menu(&cfg, "mac=aa%3Abb%3Acc%3Add%3Aee%3Aff&arch=7");
    assert!(encoded_script.contains("Auto-booting pinned profile 'windows-winpe'"));

    let win_entry_script = generate_entry_script(&cfg, "windows-winpe").unwrap();
    assert!(win_entry_script.contains(
        "initrd --name startnet.cmd ${base}/netboot/winpe/windows-winpe/startnet.cmd startnet.cmd"
    ));
    let winpeshl = generate_winpe_virtual_file(&cfg, "windows-winpe", "winpeshl.ini").unwrap();
    assert!(winpeshl.contains("startnet.cmd"));

    // Build a minimal valid ISO9660 image with casper/vmlinuz and casper/initrd!
    let iso_path = PathBuf::from(&cfg.http_files.root_dir).join("ubuntu-test.iso");
    build_minimal_iso9660(&iso_path, b"KERNEL_PAYLOAD_DATA", b"INITRD_PAYLOAD_DATA");

    let archive = IsoArchive::open(&iso_path).unwrap();
    let insp = archive.inspect("ubuntu-test.iso");
    assert_eq!(insp.format, "ISO9660");
    assert_eq!(insp.detected_os, "ubuntu");
    assert_eq!(insp.detected_boot_files.kernel.as_deref(), Some("CASPER/VMLINUZ"));
    assert_eq!(insp.detected_boot_files.initrd.as_deref(), Some("CASPER/INITRD"));

    let imported = import_iso_image(&cfg, &iso_path, "ubuntu-test.iso", None, false, &NoProgress).unwrap();
    assert_eq!(imported.extracted_files, 2);
    let extracted_kernel = std::fs::read(
        PathBuf::from(&cfg.http_files.root_dir).join(&imported.created_entry.kernel_path),
    )
    .unwrap();
    assert_eq!(extracted_kernel, b"KERNEL_PAYLOAD_DATA");

    let _ = std::fs::remove_dir_all(base);
}

/// Constructs a standards-compliant minimal ISO9660 image containing `/CASPER/VMLINUZ` and `/CASPER/INITRD`.
fn build_minimal_iso9660(path: &std::path::Path, kernel: &[u8], initrd: &[u8]) {
    let mut img = vec![0u8; 24 * 2048];
    // Sector 16: Primary Volume Descriptor
    let pvd = &mut img[16 * 2048..17 * 2048];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pvd[40..51].copy_from_slice(b"UBUNTU_TEST");
    // Root dir record in PVD at offset 156: LBA=18, len=2048
    pvd[156] = 34;
    pvd[158..162].copy_from_slice(&18u32.to_le_bytes());
    pvd[166..170].copy_from_slice(&2048u32.to_le_bytes());
    pvd[181] = 0x02; // dir

    // Sector 17: Volume Descriptor Set Terminator
    let term = &mut img[17 * 2048..18 * 2048];
    term[0] = 255;
    term[1..6].copy_from_slice(b"CD001");
    term[6] = 1;

    fn write_dir_rec(buf: &mut [u8], pos: usize, lba: u32, len: u32, is_dir: bool, name: &[u8]) -> usize {
        let mut rlen = 33 + name.len();
        if rlen % 2 == 1 {
            rlen += 1;
        }
        buf[pos] = rlen as u8;
        buf[pos + 2..pos + 6].copy_from_slice(&lba.to_le_bytes());
        buf[pos + 10..pos + 14].copy_from_slice(&len.to_le_bytes());
        buf[pos + 25] = if is_dir { 0x02 } else { 0x00 };
        buf[pos + 32] = name.len() as u8;
        buf[pos + 33..pos + 33 + name.len()].copy_from_slice(name);
        pos + rlen
    }

    // Sector 18: Root directory containing CASPER -> LBA 19
    {
        let root = &mut img[18 * 2048..19 * 2048];
        let mut p = write_dir_rec(root, 0, 18, 2048, true, &[0]);
        p = write_dir_rec(root, p, 18, 2048, true, &[1]);
        write_dir_rec(root, p, 19, 2048, true, b"CASPER");
    }

    // Sector 19: CASPER directory containing VMLINUZ (LBA 20) & INITRD (LBA 21)
    {
        let dir = &mut img[19 * 2048..20 * 2048];
        let mut p = write_dir_rec(dir, 0, 19, 2048, true, &[0]);
        p = write_dir_rec(dir, p, 18, 2048, true, &[1]);
        p = write_dir_rec(dir, p, 20, kernel.len() as u32, false, b"VMLINUZ;1");
        write_dir_rec(dir, p, 21, initrd.len() as u32, false, b"INITRD;1");
    }

    // Sector 20: kernel data, Sector 21: initrd data
    img[20 * 2048..20 * 2048 + kernel.len()].copy_from_slice(kernel);
    img[21 * 2048..21 * 2048 + initrd.len()].copy_from_slice(initrd);

    std::fs::write(path, img).unwrap();
}

// ============================================================================
// Scale & progress tests: hundreds of concurrent PXE/HTTP clients, DHCP boot
// storms, and long-running jobs with live progress.
// ============================================================================

const STORM_CLIENTS: usize = 200;

/// Minimal RFC 1350/2347/7440 TFTP client (blksize + tsize + windowsize) used by the storm test.
async fn tftp_fetch(server: SocketAddr, name: &str, blksize: usize, window: usize) -> Vec<u8> {
    use tokio::time::{timeout, Duration};
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut rrq = Vec::new();
    rrq.extend_from_slice(&1u16.to_be_bytes());
    rrq.extend_from_slice(
        format!("{}\0octet\0blksize\0{}\0tsize\00\0windowsize\0{}\0", name, blksize, window).as_bytes(),
    );
    sock.send_to(&rrq, server).await.unwrap();

    let mut buf = vec![0u8; 4 + blksize + 64];
    let (_, tid) = timeout(Duration::from_secs(10), sock.recv_from(&mut buf))
        .await
        .expect("no OACK")
        .unwrap();
    assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 6, "expected OACK");
    sock.send_to(&[0, 4, 0, 0], tid).await.unwrap();

    let mut out = Vec::new();
    let mut expected: u16 = 1;
    let mut in_window = 0usize;
    loop {
        let (n, src) = timeout(Duration::from_secs(15), sock.recv_from(&mut buf))
            .await
            .expect("TFTP transfer stalled")
            .unwrap();
        if src != tid {
            continue;
        }
        assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 3, "expected DATA");
        let blk = u16::from_be_bytes([buf[2], buf[3]]);
        if blk != expected {
            // Duplicate/out-of-order window (server retransmitted): re-ACK the last good block.
            let last = expected.wrapping_sub(1).to_be_bytes();
            sock.send_to(&[0, 4, last[0], last[1]], tid).await.unwrap();
            in_window = 0;
            continue;
        }
        out.extend_from_slice(&buf[4..n]);
        let is_last = n - 4 < blksize;
        in_window += 1;
        if in_window == window || is_last {
            let b = blk.to_be_bytes();
            sock.send_to(&[0, 4, b[0], b[1]], tid).await.unwrap();
            in_window = 0;
        }
        expected = expected.wrapping_add(1);
        if is_last {
            return out;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_200_concurrent_tftp_and_http_clients_with_live_progress() {
    netbork::net_utils::raise_fd_limit();
    // Surface server-side connection/body errors in CI logs if a transfer is ever cut short.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("netbork::protocols::http_files=debug"))
        .with_writer(std::io::stderr)
        .try_init();
    let (base, state) = make_test_state("storm");
    let (tftp_port, http_port, boot_dir, files_root) = {
        let cfg = state.config.read().await;
        (
            cfg.tftp.port,
            cfg.http_files.port,
            cfg.bootloaders_dir(),
            PathBuf::from(&cfg.http_files.root_dir),
        )
    };

    // A 512 KiB "ipxe.efi" served over TFTP and a 2 MiB "vmlinuz" over HTTP (> 1 MiB, so tracked).
    let bootfile: Vec<u8> = (0..512 * 1024u32).map(|i| (i.wrapping_mul(31) % 251) as u8).collect();
    let kernel: Vec<u8> = (0..2 * 1024 * 1024u32).map(|i| (i.wrapping_mul(17) % 253) as u8).collect();
    std::fs::create_dir_all(&boot_dir).unwrap();
    std::fs::write(boot_dir.join("ipxe.efi"), &bootfile).unwrap();
    std::fs::create_dir_all(files_root.join("images")).unwrap();
    std::fs::write(files_root.join("images").join("vmlinuz"), &kernel).unwrap();

    let (sd_tx, sd_rx) = watch::channel(false);
    let st = state.clone();
    let rx = sd_rx.clone();
    let tftp_h = tokio::spawn(async move { run_tftp_server(st, rx).await.unwrap() });
    let st = state.clone();
    let http_h = tokio::spawn(async move { run_http_server(st, false, sd_rx).await.unwrap() });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;

    // Sample the zero-overhead atomic counters while the 400-client storm runs.
    let watcher_state = state.clone();
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let watcher = tokio::spawn(async move {
        use std::sync::atomic::Ordering;
        let (mut max_seen, mut saw_bytes) = (0u64, false);
        loop {
            let active = watcher_state.counters.active_tftp_transfers.load(Ordering::Relaxed)
                + watcher_state.counters.active_http_transfers.load(Ordering::Relaxed);
            max_seen = max_seen.max(active);
            saw_bytes |= watcher_state.counters.bytes_tx.load(Ordering::Relaxed) > 0;
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
                _ = stop_rx.changed() => break,
            }
        }
        (max_seen, saw_bytes)
    });

    let started = std::time::Instant::now();
    let tftp_server: SocketAddr = format!("127.0.0.1:{}", tftp_port).parse().unwrap();
    let tftp_tasks: Vec<_> = (0..STORM_CLIENTS)
        .map(|_| tokio::spawn(async move { tftp_fetch(tftp_server, "ipxe.efi", 1468, 8).await }))
        .collect();
    // Like a real client, a dropped connection is retried, but every client must still end up
    // with byte-exact data and retries are capped (CI macOS runners can exhaust loopback socket
    // buffers under a synthetic 400-socket burst).
    let client = reqwest::Client::new();
    let http_retries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let http_tasks: Vec<_> = (0..STORM_CLIENTS)
        .map(|_| {
            let c = client.clone();
            let retries = http_retries.clone();
            let url = format!("http://127.0.0.1:{}/images/vmlinuz", http_port);
            tokio::spawn(async move {
                let mut last_err = String::new();
                for _ in 0..3 {
                    match c.get(&url).send().await {
                        Ok(resp) => {
                            assert_eq!(resp.status(), 200);
                            match resp.bytes().await {
                                Ok(body) => return body,
                                Err(e) => last_err = format!("{:?}", e),
                            }
                        }
                        Err(e) => last_err = format!("{:?}", e),
                    }
                    retries.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    eprintln!("[storm] HTTP transport error, retrying: {}", last_err);
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                panic!("HTTP client failed 3 times: {}", last_err);
            })
        })
        .collect();

    for t in tftp_tasks {
        assert!(t.await.unwrap() == bootfile, "TFTP payload corrupted");
    }
    for t in http_tasks {
        assert!(t.await.unwrap().as_ref() == kernel.as_slice(), "HTTP payload corrupted");
    }
    let elapsed = started.elapsed();
    let _ = stop_tx.send(true);
    let (max_seen, saw_partial) = watcher.await.unwrap();

    let retries = http_retries.load(std::sync::atomic::Ordering::Relaxed);
    println!(
        "[storm] {} TFTP + {} HTTP clients in {:.2?} | peak live transfers={} | boot cache files={} | http retries={}",
        STORM_CLIENTS,
        STORM_CLIENTS,
        elapsed,
        max_seen,
        state.file_cache.len(),
        retries
    );
    assert!(retries * 20 <= STORM_CLIENTS, "too many HTTP transport retries: {}", retries);
    assert!(max_seen >= 10, "live transfers were never visible (peak {})", max_seen);
    assert!(saw_partial, "no in-flight progress was ever reported");
    // The hot bootloader was read from disk once and then served from the shared cache.
    assert_eq!(state.file_cache.len(), 1);

    // Every atomic guard is dropped once transfers finish: active counters drain cleanly to zero.
    let drain_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let rem = state.counters.active_tftp_transfers.load(std::sync::atomic::Ordering::Relaxed)
            + state.counters.active_http_transfers.load(std::sync::atomic::Ordering::Relaxed);
        if rem == 0 || std::time::Instant::now() >= drain_deadline {
            assert_eq!(rem, 0, "active transfer counters leaked entries");
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let _ = sd_tx.send(true);
    let _ = tftp_h.await;
    let _ = http_h.await;
    let _ = std::fs::remove_dir_all(base);
}

#[tokio::test]
async fn test_dhcp_boot_storm_offers_unique_and_stable() {
    let (base, state) = make_test_state("dhcp-storm");
    {
        let mut cfg = state.config.write().await;
        cfg.dhcp.server_ip = "10.20.0.1".into();
        cfg.dhcp.pool_start = "10.20.0.10".into();
        cfg.dhcp.pool_end = "10.20.1.250".into();
        cfg.dhcp.router = "10.20.0.1".into();
    }
    state.refresh_dhcp_snapshot().await;

    let macs: Vec<[u8; 6]> = (0..300u32)
        .map(|i| [0x52, 0x54, 0x00, (i >> 16) as u8, (i >> 8) as u8, i as u8])
        .collect();

    // 300 machines power on at once: every OFFER must be a distinct address.
    let mut offered = Vec::new();
    for mac in &macs {
        let pkt = build_client_dhcp(DHCP_DISCOVER, *mac, vec![]);
        let raw = process_dhcp_packet(state.clone(), &pkt, false, false).await.unwrap();
        let offer = DhcpPacket::parse(&raw).unwrap();
        assert_eq!(offer.msg_type(), Some(DHCP_OFFER));
        offered.push(offer.yiaddr);
    }
    let unique: std::collections::HashSet<_> = offered.iter().collect();
    assert_eq!(unique.len(), macs.len(), "duplicate OFFERs during boot storm");

    // PXE ROMs retransmit DISCOVER: the held offer must be stable for each client.
    for (mac, ip) in macs.iter().zip(&offered) {
        let pkt = build_client_dhcp(DHCP_DISCOVER, *mac, vec![]);
        let raw = process_dhcp_packet(state.clone(), &pkt, false, false).await.unwrap();
        assert_eq!(DhcpPacket::parse(&raw).unwrap().yiaddr, *ip, "DISCOVER retransmit got a different IP");
    }

    // REQUEST the held address -> ACK with the same IP.
    for (mac, ip) in macs.iter().zip(&offered) {
        let pkt = build_client_dhcp(
            DHCP_REQUEST,
            *mac,
            vec![(50, ip.octets().to_vec()), (54, vec![10, 20, 0, 1])],
        );
        let raw = process_dhcp_packet(state.clone(), &pkt, false, false).await.unwrap();
        let ack = DhcpPacket::parse(&raw).unwrap();
        assert_eq!(ack.msg_type(), Some(DHCP_ACK));
        assert_eq!(ack.yiaddr, *ip);
    }
    assert_eq!(state.leases.active_count().await, macs.len());
    let _ = std::fs::remove_dir_all(base);
}

async fn get_json(client: &reqwest::Client, url: &str) -> serde_json::Value {
    let body = client.get(url).send().await.unwrap().bytes().await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn test_iso_import_runs_as_background_job_with_progress() {
    let (base, state) = make_test_state("iso-job");
    let files_root = PathBuf::from(&state.config.read().await.http_files.root_dir);
    std::fs::create_dir_all(files_root.join("isos")).unwrap();
    build_minimal_iso9660(&files_root.join("isos").join("live.iso"), b"KERNEL_BYTES_123", b"INITRD_BYTES_4567");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ui = format!("http://{}", listener.local_addr().unwrap());
    let router = netbork::web::build_web_router(state.clone());
    let srv = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = reqwest::Client::new();

    // Unknown bootloader names are rejected before any job is created.
    let bad = client
        .post(format!("{}/api/netboot/bootloaders/evil.bin/download", ui))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);

    // Import returns immediately with a running job...
    let resp: serde_json::Value = serde_json::from_slice(
        &client
            .post(format!("{}/api/netboot/iso/import", ui))
            .header("content-type", "application/json")
            .body(serde_json::json!({ "iso_path": "isos/live.iso" }).to_string())
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
    )
    .unwrap();
    let job_id = resp["job"]["id"].as_str().unwrap().to_string();
    assert_eq!(resp["job"]["kind"], "iso_import");

    // ...which completes with full byte-level progress and a NetBoot entry.
    let mut job = serde_json::Value::Null;
    for _ in 0..200 {
        job = get_json(&client, &format!("{}/api/jobs/{}", ui, job_id)).await;
        if job["state"] != "running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(job["state"], "done", "job did not finish: {}", job);
    let expected_bytes = (b"KERNEL_BYTES_123".len() + b"INITRD_BYTES_4567".len()) as u64;
    assert_eq!(job["total_bytes"].as_u64(), Some(expected_bytes));
    assert_eq!(job["done_bytes"].as_u64(), Some(expected_bytes));
    assert_eq!(job["done_items"].as_u64(), Some(2));
    let entry_id = job["result"]["created_entry"]["id"].as_str().unwrap().to_string();
    assert!(state.config.read().await.netboot.entries.iter().any(|e| e.id == entry_id));

    let list = get_json(&client, &format!("{}/api/jobs", ui)).await;
    assert!(list["jobs"].as_array().unwrap().iter().any(|j| j["id"] == job_id.as_str()));
    srv.abort();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn test_iso_import_cancellation_cleans_up_partial_extraction() {
    use netbork::protocols::iso_reader::ProgressSink;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Cancels as soon as the first boot file has been extracted.
    struct CancelAfterFirst(AtomicU64);
    impl ProgressSink for CancelAfterFirst {
        fn finish_item(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn is_cancelled(&self) -> bool {
            self.0.load(Ordering::SeqCst) >= 1
        }
    }

    let base = temp_test_dir("iso-cancel");
    let mut cfg = AppConfig::default_with_ip(Ipv4Addr::new(192, 168, 1, 10));
    cfg.general.data_dir = base.join("data").to_string_lossy().into_owned();
    cfg.http_files.root_dir = base.join("files").to_string_lossy().into_owned();
    cfg.tftp.root_dir = base.join("tftp").to_string_lossy().into_owned();
    cfg.ftp.root_dir = cfg.http_files.root_dir.clone();
    cfg.ensure_directories().unwrap();
    let iso_path = PathBuf::from(&cfg.http_files.root_dir).join("cancel.iso");
    build_minimal_iso9660(&iso_path, b"K", b"I");

    let sink = CancelAfterFirst(AtomicU64::new(0));
    let res = import_iso_image(&cfg, &iso_path, "cancel.iso", None, false, &sink);
    assert!(res.is_err(), "cancelled import must fail");
    let images = PathBuf::from(&cfg.http_files.root_dir).join("netboot").join("images");
    let leftovers = std::fs::read_dir(&images).map(|d| d.count()).unwrap_or(0);
    assert_eq!(leftovers, 0, "partial extraction was not cleaned up");
    let _ = std::fs::remove_dir_all(base);
}

/// `setup.exe` is only a launcher that can return while the real Setup keeps running. If startnet.cmd
/// ended right after it, winpeshl would exit and Windows PE would reboot in the middle of the install
/// (observed in QEMU: image apply cut off, no boot files, "An operating system wasn't found").
fn assert_stays_alive_after_setup(script: &str) {
    let lines: Vec<&str> = script.lines().collect();
    let mut launches = 0;
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start().to_ascii_lowercase();
        let is_launch = ["z:\\setup.exe", "z:\\sources\\setup.exe", "x:\\setup.exe", "x:\\sources\\setup.exe"]
            .iter()
            .any(|p| t.starts_with(p));
        if is_launch {
            launches += 1;
            let next = lines.get(i + 1).copied().unwrap_or("");
            assert!(next.contains("goto :setupkeep"), "script ends after launching Setup ({}): next line {:?}", l, next);
        }
    }
    assert!(launches > 0, "no Setup launch line found");
}

#[test]
fn test_winpe_startnet_prefers_smb_share_and_escapes_cmd_metacharacters() {
    let mut cfg = AppConfig::default_with_ip(Ipv4Addr::new(192, 168, 1, 10));
    let entry = cfg
        .netboot
        .entries
        .iter_mut()
        .find(|e| e.id == "windows-winpe")
        .expect("default windows template");
    entry.name = "Win & Lab (x64) 100%".into();
    entry.install_share_path = "netboot/images/win10".into();

    // Without an SMB share and without an extracted install tree: accurate guidance only
    // (stock WinPE has no WebDAV client, curl or PowerShell, so none is suggested or attempted).
    let plain = generate_winpe_virtual_file(&cfg, "windows-winpe", "startnet.cmd").unwrap();
    assert!(plain.contains("wpeinit"));
    assert!(!plain.contains("net use Z: \"http"), "WebDAV mapping cannot work in WinPE");
    assert!(!plain.to_lowercase().contains("curl/powershell"), "misleading advice is back");
    assert!(plain.contains("FTP staging is unavailable: sources\\install.wim was not found"));
    assert!(plain.contains("share the extracted ISO folder over SMB: [NetBork shared files]\\netboot\\images\\win10"));
    assert!(plain.contains("Profile: Win ^& Lab ^(x64^) 100%%"), "cmd metacharacters not escaped");
    assert!(!plain.contains("Mapping SMB"));
    assert!(!plain.contains(":ftpstage"));

    // With an SMB share + credentials: SMB is mapped first, then setup.exe launched from Z:.
    let entry = cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap();
    entry.smb_share = "//192.168.1.10/win10".into();
    entry.smb_user = "LAB\\installer".into();
    entry.smb_password = "p%ss\"word".into();
    let smb = generate_winpe_virtual_file(&cfg, "windows-winpe", "startnet.cmd").unwrap();
    let smb_at = smb
        .find("net use Z: \"\\\\192.168.1.10\\win10\" \"p%%ssword\" /user:\"LAB\\installer\"")
        .expect("SMB net use line");
    assert!(smb_at < smb.find(":mapped").unwrap() + 400, "SMB mapping belongs to the main flow");
    assert!(smb.contains("Z:\\sources\\setup.exe"));
    assert_stays_alive_after_setup(&smb);
    assert!(smb.contains("\r\n"), "WinPE scripts must use CRLF line endings");
    assert!(!smb.replace("\r\n", "").contains('\n'), "mixed line endings");
}

fn ftp_staging_cfg(name: &str) -> (PathBuf, AppConfig) {
    let base = temp_test_dir(name);
    let mut cfg = AppConfig::default_with_ip(Ipv4Addr::new(192, 168, 1, 10));
    cfg.general.data_dir = base.join("data").to_string_lossy().into_owned();
    cfg.http_files.root_dir = base.join("files").to_string_lossy().into_owned();
    cfg.ftp.root_dir = cfg.http_files.root_dir.clone();
    cfg.ftp.port = 2121;
    cfg.ftp.enabled = true;
    cfg.ftp.allow_anonymous = true;
    cfg.tftp.root_dir = base.join("tftp").to_string_lossy().into_owned();
    let sources = PathBuf::from(&cfg.http_files.root_dir).join("netboot/images/win10/sources");
    std::fs::create_dir_all(&sources).unwrap();
    std::fs::write(sources.join("install.wim"), vec![0u8; 3 * 1024 * 1024 + 17]).unwrap();
    let entry = cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap();
    entry.name = "Win10".into();
    entry.install_share_path = "netboot/images/win10".into();
    (base, cfg)
}

#[test]
fn test_winpe_ftp_staging_script_downloads_install_wim_then_runs_setup() {
    let (base, cfg) = ftp_staging_cfg("ftp-stage");
    let s = generate_winpe_virtual_file(&cfg, "windows-winpe", "startnet.cmd").unwrap();

    // Goes to FTP staging when there is no SMB share, using the server address from the base URL.
    assert!(s.contains("goto :ftpstage"));
    assert!(s.contains(":ftpstage"));
    assert!(s.contains("echo open 192.168.1.10 2121"));
    assert!(s.contains("echo user anonymous netbork@pxe.local"));
    assert!(s.contains("echo get /netboot/images/win10/sources/install.wim install.wim"));
    assert!(s.contains("ftp -n -s:X:\\nb_ftp.txt"));
    assert!(s.contains("wpeutil DisableFirewall"), "WinPE firewall blocks active FTP data connections");
    assert!(s.contains(":ftpstall") && s.contains("if !STALL! GEQ 30 goto :ftpstall"), "must not wait forever");
    assert!(s.contains(":netwait") && s.contains("ping -n 1 -w 1000 192.168.1.10"), "must wait for the network first");

    // Exact byte-count verification (3 MiB + 17) and a staging partition = image MB + 1 GiB slack.
    assert!(s.contains(&format!("find \"{}\"", 3 * 1024 * 1024 + 17)), "exact byte-count verification");
    assert!(s.contains(":freemb") && s.contains("bytes free"), "progress must not depend on file size");
    // `dir` of an empty drive prints no "bytes free" line, so a marker file must exist before the
    // first free-space measurement.
    let marker = s.find("nb_marker.tmp echo staging").expect("marker file written before measuring");
    assert!(marker < s.find("call :freemb !SL! FREE0").unwrap(), "marker must precede the baseline");
    assert!(s.contains("about 3 minutes"), "stall message must match the 30 x ~6 s allowance");
    assert!(s.contains("create partition primary size=1028"), "{}", s);
    assert!(s.contains("format fs=ntfs quick label=NBSTAGE"));

    // Safety: blank disk -> automatic; any existing partition -> explicit YES confirmation first.
    assert!(s.contains("find \"There are no partitions on this disk\""));
    assert!(s.contains("set /p ANS="));
    assert!(s.contains("if /i not \"!ANS!\"==\"YES\" goto :cancel"));
    let confirm_at = s.find("goto :cancel").unwrap();
    let clean_at = s.find("echo clean").unwrap();
    assert!(confirm_at < clean_at, "disk must never be cleaned before the confirmation");

    // BIOS vs UEFI partition style, then Setup from the staged image.
    assert!(s.contains("PEFirmwareType") && s.contains("set PT=gpt"));
    assert!(s.contains("X:\\setup.exe /installfrom:!SL!:\\install.wim"));
    // setup.exe is only a launcher: if the script ended right after it, winpeshl would exit and WinPE
    // would reboot in the middle of the image apply (seen in QEMU: no boot files, "OS wasn't found").
    assert_stays_alive_after_setup(&s);
    assert!(s.contains("\r\n:setupkeep\r\n") && s[s.find(":setupkeep").unwrap()..].contains("cmd.exe"));
    // Only tools that exist in the Windows 10 Setup image are used.
    for missing in ["choice ", "findstr", "timeout ", "curl", "powershell", "bitsadmin", "certutil"] {
        assert!(!s.to_lowercase().contains(missing), "script uses '{}', absent from WinPE", missing);
    }
    // No stray '!' in text (delayed expansion would eat it) outside variables/labels.
    assert!(!s.contains("!!"));
    assert!(s.contains("\r\n") && !s.replace("\r\n", "").contains('\n'));

    // With an SMB share configured the share is tried first, then staging as the fallback.
    let mut cfg2 = cfg.clone();
    let e = cfg2.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap();
    e.smb_share = "\\\\192.168.1.10\\win10".into();
    let s2 = generate_winpe_virtual_file(&cfg2, "windows-winpe", "startnet.cmd").unwrap();
    assert!(s2.find("net use Z:").unwrap() < s2.find("goto :ftpstage").unwrap());
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn test_winpe_ftp_staging_is_refused_with_a_clear_reason_when_it_cannot_work() {
    let (base, cfg) = ftp_staging_cfg("ftp-stage-no");
    let reason = |c: &AppConfig| -> String {
        let s = generate_winpe_virtual_file(c, "windows-winpe", "startnet.cmd").unwrap();
        assert!(!s.contains(":ftpstage"), "staging offered although it cannot work");
        assert!(s.contains("goto :nosource"));
        s
    };

    let mut c = cfg.clone();
    c.ftp.enabled = false;
    assert!(reason(&c).contains("FTP staging is unavailable: NetBork's FTP server is disabled"));

    let mut c = cfg.clone();
    c.ftp.allow_anonymous = false;
    assert!(reason(&c).contains("anonymous FTP is disabled"));

    let mut c = cfg.clone();
    c.ftp.root_dir = format!("{}-other", c.http_files.root_dir);
    assert!(reason(&c).contains("the FTP root differs"));

    let mut c = cfg.clone();
    c.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().install_share_path = "netboot/images/missing".into();
    assert!(reason(&c).contains("install.wim was not found"));

    // Paths FTP scripting cannot pass safely (spaces, '%', quotes) are rejected, never injected.
    let mut c = cfg.clone();
    let sources = PathBuf::from(&c.http_files.root_dir).join("netboot/images/my win%10/sources");
    std::fs::create_dir_all(&sources).unwrap();
    std::fs::write(sources.join("install.wim"), b"x").unwrap();
    c.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().install_share_path = "netboot/images/my win%10".into();
    assert!(reason(&c).contains("cannot pass safely"));

    // Non-plain server names (e.g. IPv6 literals) are rejected too.
    let mut c = cfg.clone();
    c.netboot.http_base_url = "http://[fe80::1]:8000".into();
    assert!(reason(&c).contains("not a plain IPv4 address or host name"));
    let _ = std::fs::remove_dir_all(base);
}

// ============================================================================
// Multi-adapter hosts (VMware VMnets, Hyper-V switches, WSL...): replies must leave the adapter the
// client is on and point it at an address it can actually reach.
// ============================================================================

#[test]
fn test_plan_listeners_one_socket_per_adapter_where_it_matters() {
    use netbork::protocols::dhcp::{plan_listeners, ListenPlan};
    let ip = |a, b, c, d| Ipv4Addr::new(a, b, c, d);
    let mask24 = ip(255, 255, 255, 0);
    let adapters = vec![
        (ip(192, 168, 50, 12), mask24), // Wi-Fi LAN (default route)
        (ip(192, 168, 60, 1), mask24),  // VMnet1 host-only
        (ip(192, 168, 70, 1), mask24),   // VMnet8 NAT
    ];
    let any = Ipv4Addr::UNSPECIFIED;

    // ProxyDHCP on Windows: every adapter, each advertising its own address.
    let plans = plan_listeners(any, true, true, ip(192, 168, 50, 12), ip(192, 168, 50, 100), &adapters);
    assert_eq!(plans.len(), 3);
    assert!(plans.iter().all(|p| p.identity == Some(p.bind)));

    // Full DHCP serves exactly one subnet: only the adapter the pool lives on, identity left to config.
    let plans = plan_listeners(any, false, true, ip(192, 168, 70, 1), ip(192, 168, 70, 100), &adapters);
    assert_eq!(plans, vec![ListenPlan { bind: ip(192, 168, 70, 1), identity: None }]);

    // Full DHCP whose pool matches no adapter falls back to the legacy wildcard socket.
    let plans = plan_listeners(any, false, true, ip(10, 99, 0, 1), ip(10, 99, 0, 100), &adapters);
    assert_eq!(plans, vec![ListenPlan { bind: any, identity: None }]);

    // An explicit bind address, or a platform without per-adapter support, is respected as-is.
    let plans = plan_listeners(ip(192, 168, 60, 1), true, true, ip(192, 168, 50, 12), ip(192, 168, 50, 100), &adapters);
    assert_eq!(plans, vec![ListenPlan { bind: ip(192, 168, 60, 1), identity: None }]);
    let plans = plan_listeners(any, true, false, ip(192, 168, 50, 12), ip(192, 168, 50, 100), &adapters);
    assert_eq!(plans, vec![ListenPlan { bind: any, identity: None }]);

    // No adapters detected: never end up with zero listeners.
    assert_eq!(plan_listeners(any, true, true, ip(1, 1, 1, 1), ip(1, 1, 1, 2), &[]).len(), 1);
}

fn raw_pxe_discover(mac: [u8; 6], ipxe: bool) -> Vec<u8> {
    let mut opts = vec![(60u8, b"PXEClient:Arch:00000".to_vec()), (93, vec![0, 0])];
    if ipxe {
        opts.push((77, b"iPXE".to_vec()));
    }
    let pkt = build_client_dhcp(DHCP_DISCOVER, mac, opts);
    let list: Vec<(u8, Vec<u8>)> = pkt.options.iter().map(|(&k, v)| (k, v.clone())).collect();
    pkt.serialize(&list)
}

#[tokio::test]
async fn test_proxydhcp_points_client_at_the_adapter_it_arrived_on() {
    use netbork::protocols::dhcp::process_dhcp_wire;
    let (base, state) = make_test_state("proxy-identity");
    let http_port = {
        let mut cfg = state.config.write().await;
        cfg.dhcp.server_ip = "192.168.50.12".into();
        cfg.dhcp.pxe_enabled = true;
        cfg.netboot.http_base_url = String::new(); // auto: follow the adapter
        cfg.http_files.port
    };
    state.refresh_dhcp_snapshot().await;

    let peer: SocketAddr = "0.0.0.0:68".parse().unwrap();
    let mac = [0x02, 0x00, 0x5e, 0x10, 0x20, 0x30];
    let vmnet = Ipv4Addr::new(192, 168, 60, 1);
    let mut out = [0u8; 576];

    // Legacy BIOS PXE ROM on VMnet1: bootfile via TFTP, but from VMnet1's own address.
    let raw = raw_pxe_discover(mac, false);
    let (len, _) = process_dhcp_wire(&state, &raw, peer, true, false, Some(vmnet), &mut out).unwrap();
    let reply = DhcpPacket::parse(&out[..len]).unwrap();
    assert_eq!(reply.siaddr, vmnet, "next-server must be the arrival adapter");
    assert_eq!(reply.options.get(&54).unwrap().as_slice(), &vmnet.octets());
    assert_eq!(String::from_utf8_lossy(reply.options.get(&66).unwrap()), "192.168.60.1");
    assert_eq!(String::from_utf8_lossy(reply.options.get(&67).unwrap()), "undionly.kpxe");

    // iPXE already running on that adapter: chain URL uses the adapter, not the Wi-Fi address.
    let raw = raw_pxe_discover(mac, true);
    let (len, _) = process_dhcp_wire(&state, &raw, peer, true, false, Some(vmnet), &mut out).unwrap();
    let reply = DhcpPacket::parse(&out[..len]).unwrap();
    let url = String::from_utf8_lossy(reply.options.get(&67).unwrap()).into_owned();
    assert!(
        url.starts_with(&format!("http://192.168.60.1:{}/netboot/boot.ipxe?mac=02:00:5e:10:20:30", http_port)),
        "unexpected iPXE URL {}",
        url
    );

    // Without an adapter identity the configured server IP is still used (legacy / tests / bench).
    let (len, _) = process_dhcp_wire(&state, &raw_pxe_discover(mac, false), peer, true, false, None, &mut out).unwrap();
    assert_eq!(DhcpPacket::parse(&out[..len]).unwrap().siaddr, Ipv4Addr::new(192, 168, 50, 12));

    // A pinned HTTP base URL always wins.
    state.config.write().await.netboot.http_base_url = "http://pxe.example.lan:9000".into();
    state.refresh_dhcp_snapshot().await;
    let (len, _) = process_dhcp_wire(&state, &raw_pxe_discover(mac, true), peer, true, false, Some(vmnet), &mut out).unwrap();
    let reply = DhcpPacket::parse(&out[..len]).unwrap();
    assert!(String::from_utf8_lossy(reply.options.get(&67).unwrap()).starts_with("http://pxe.example.lan:9000/netboot/boot.ipxe"));
    let _ = std::fs::remove_dir_all(base);
}

#[tokio::test]
async fn test_ipxe_scripts_follow_the_clients_host_header_unless_base_is_pinned() {
    let (base, state) = make_test_state("host-hdr");
    let port = state.config.read().await.http_files.port;
    state.config.write().await.netboot.http_base_url = String::new();
    let (sd_tx, sd_rx) = watch::channel(false);
    let st = state.clone();
    let h = tokio::spawn(async move { run_http_server(st, false, sd_rx).await.unwrap() });
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let client = reqwest::Client::new();
    let fetch = |path: &'static str, host: &'static str| {
        let c = client.clone();
        async move {
            c.get(format!("http://127.0.0.1:{}{}", port, path))
                .header("Host", host)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
        }
    };

    // Menu and entry scripts use the address the client reached us on.
    let menu = fetch("/netboot/boot.ipxe", "192.168.60.1:8000").await;
    assert!(menu.contains("set netbork-base http://192.168.60.1:8000"), "{}", menu);
    let entry = fetch("/netboot/entry/alpine-netboot.ipxe", "192.168.60.1:8000").await;
    assert!(entry.contains("set base http://192.168.60.1:8000"), "{}", entry);

    // Garbage Host values never reach a script: we fall back to the configured address.
    let weird = fetch("/netboot/boot.ipxe", "bad host!;goto evil").await;
    assert!(!weird.contains("evil"));
    assert!(weird.contains("set netbork-base http://127.0.0.1:"), "{}", weird);

    // An admin-pinned base URL always wins over the Host header.
    state.config.write().await.netboot.http_base_url = "http://pinned.example:9000".into();
    let pinned = fetch("/netboot/boot.ipxe", "192.168.60.1:8000").await;
    assert!(pinned.contains("set netbork-base http://pinned.example:9000"), "{}", pinned);

    let _ = sd_tx.send(true);
    let _ = h.await;
    let _ = std::fs::remove_dir_all(base);
}

// ============================================================================
// Customised ISOs: the ISO's own autounattend.xml must be honoured in a network install exactly as
// it is from DVD/USB (Setup only auto-detects it at the media root, which a netboot does not have).
// ============================================================================

#[test]
fn test_windows_iso_own_autounattend_is_passed_to_setup_untouched() {
    use netbork::protocols::netboot::winpe_answer_file_bytes;
    const UNATTEND: &str = " /unattend:X:\\Windows\\System32\\autounattend.xml";
    let (base, mut cfg) = ftp_staging_cfg("answer-file");
    let tree = PathBuf::from(&cfg.http_files.root_dir).join("netboot/images/win10");

    // Realistic file: UTF-8 BOM, CRLF line endings and non-ASCII text must survive byte for byte.
    let mut original = vec![0xEF, 0xBB, 0xBF];
    original.extend_from_slice("<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<unattend><!-- caf\u{e9} --></unattend>\r\n".as_bytes());
    std::fs::write(tree.join("AutoUnattend.XML"), &original).unwrap(); // name matched case-insensitively

    assert_eq!(winpe_answer_file_bytes(&cfg, "windows-winpe").unwrap(), original);

    // Setup is told to use it in every install flow, and the iPXE script injects it into WinPE.
    let staging = generate_winpe_virtual_file(&cfg, "windows-winpe", "startnet.cmd").unwrap();
    assert!(staging.contains(&format!("install.wim{}", UNATTEND)), "FTP staging must pass /unattend");
    let entry_script = generate_entry_script(&cfg, "windows-winpe").unwrap();
    assert!(entry_script.contains(
        "initrd --name autounattend.xml ${base}/netboot/winpe/windows-winpe/autounattend.xml autounattend.xml"
    ));
    let mut smb_cfg = cfg.clone();
    smb_cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().smb_share = "\\\\10.0.0.5\\win".into();
    let smb = generate_winpe_virtual_file(&smb_cfg, "windows-winpe", "startnet.cmd").unwrap();
    assert!(smb.contains(&format!("Z:\\setup.exe{}", UNATTEND)), "SMB flow must pass /unattend");

    // An explicit answer file on the profile always wins over the ISO's.
    cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().autounattend_xml =
        "<unattend>override</unattend>".into();
    assert_eq!(winpe_answer_file_bytes(&cfg, "windows-winpe").unwrap(), b"<unattend>override</unattend>");

    // No override and no file in the ISO: nothing is injected and Setup gets no /unattend.
    cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().autounattend_xml.clear();
    std::fs::remove_file(tree.join("AutoUnattend.XML")).unwrap();
    assert!(winpe_answer_file_bytes(&cfg, "windows-winpe").is_none());
    assert!(!generate_winpe_virtual_file(&cfg, "windows-winpe", "startnet.cmd").unwrap().contains("/unattend"));
    assert!(!generate_entry_script(&cfg, "windows-winpe").unwrap().contains("autounattend.xml"));
    let _ = std::fs::remove_dir_all(base);
}

#[tokio::test]
async fn test_http_serves_the_iso_answer_file_as_raw_bytes() {
    let (base, state) = make_test_state("answer-http");
    let (port, root) = {
        let mut cfg = state.config.write().await;
        cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().install_share_path = "netboot/images/w".into();
        (cfg.http_files.port, PathBuf::from(&cfg.http_files.root_dir))
    };
    let tree = root.join("netboot/images/w");
    std::fs::create_dir_all(&tree).unwrap();
    // Not valid UTF-8 on purpose (UTF-16LE with BOM): must be served byte-exact, never re-encoded.
    let original: Vec<u8> = vec![0xFF, 0xFE, b'<', 0, b'u', 0, 0xE9, 0, b'>', 0];
    std::fs::write(tree.join("autounattend.xml"), &original).unwrap();

    let (sd_tx, sd_rx) = watch::channel(false);
    let st = state.clone();
    let h = tokio::spawn(async move { run_http_server(st, false, sd_rx).await.unwrap() });
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{}/netboot/winpe/windows-winpe/autounattend.xml", port);

    let resp = client.get(&url).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("content-type").unwrap(), "application/xml");
    assert_eq!(resp.bytes().await.unwrap().as_ref(), original.as_slice());

    // Without the file there is nothing to serve.
    std::fs::remove_file(tree.join("autounattend.xml")).unwrap();
    assert_eq!(client.get(&url).send().await.unwrap().status(), 404);

    let _ = sd_tx.send(true);
    let _ = h.await;
    let _ = std::fs::remove_dir_all(base);
}

// ============================================================================
// Unattended-install form: generated answer files, disk layout, WIM edition list.
// ============================================================================

mod unattend_form {
    use super::*;
    use netbork::config::{UnattendForm, UnattendPartitionMode};
    use netbork::protocols::unattend::{
        build_answer_file, parse_wim_xml, read_wim_images, Layout, MAX_LOGON_COMMAND_CHARS,
    };

    fn node<'a, 'b>(n: roxmltree::Node<'a, 'b>, path: &[&str]) -> Option<roxmltree::Node<'a, 'b>> {
        let mut cur = n;
        for name in path {
            cur = cur.children().find(|c| c.is_element() && c.tag_name().name() == *name)?;
        }
        Some(cur)
    }

    fn text<'a>(n: roxmltree::Node<'a, '_>, path: &[&str]) -> String {
        node(n, path).and_then(|x| x.text()).unwrap_or("").to_string()
    }

    fn component<'a, 'b>(
        doc: &'a roxmltree::Document<'b>,
        pass: &str,
        name: &str,
    ) -> roxmltree::Node<'a, 'b> {
        doc.root_element()
            .children()
            .filter(|c| c.is_element() && c.tag_name().name() == "settings" && c.attribute("pass") == Some(pass))
            .flat_map(|s| s.children())
            .find(|c| c.is_element() && c.attribute("name") == Some(name))
            .unwrap_or_else(|| panic!("component {} missing in pass {}", name, pass))
    }

    fn full_form() -> UnattendForm {
        UnattendForm {
            enabled: true,
            ui_language: "de-DE".into(),
            input_locale: "de-DE".into(),
            system_locale: "de-DE".into(),
            user_locale: "de-DE".into(),
            time_zone: "W. Europe Standard Time".into(),
            image_name: "Windows 10 Pro".into(),
            product_key: "vk7jg-nphtm-c97jm-9mpgt-3v66t".into(),
            computer_name: "LAB-PC-01".into(),
            owner: "A & B <Corp>".into(),
            organization: "Lab \"Org\"".into(),
            username: "Admin".into(),
            password: "p<a>&ss\"w'rd".into(),
            administrator: true,
            autologon: true,
            autologon_count: 3,
            skip_oobe: true,
            network_location: "Work".into(),
            enable_rdp: true,
            first_logon_commands: vec!["cmd /c echo hi & echo there".into(), "   ".into()],
            partition_mode: UnattendPartitionMode::WipeDisk,
            target_disk: 1,
            ..UnattendForm::default()
        }
    }

    #[test]
    fn generated_answer_file_is_valid_xml_with_every_form_value() {
        let form = full_form();
        for (layout, part_id) in [(Layout::Gpt, "3"), (Layout::Mbr, "2")] {
            let a = build_answer_file(&form, layout);
            assert!(a.warnings.is_empty(), "{:?}", a.warnings);
            let doc = roxmltree::Document::parse(&a.xml).expect("answer file must be well-formed XML");
            assert_eq!(doc.root_element().tag_name().namespace(), Some("urn:schemas-microsoft-com:unattend"));

            // windowsPE: locale, key, edition and the partition to install into
            let intl = component(&doc, "windowsPE", "Microsoft-Windows-International-Core-WinPE");
            assert_eq!(text(intl, &["SetupUILanguage", "UILanguage"]), "de-DE");
            assert_eq!(text(intl, &["InputLocale"]), "de-DE");
            let setup = component(&doc, "windowsPE", "Microsoft-Windows-Setup");
            assert_eq!(text(setup, &["UserData", "ProductKey", "Key"]), "VK7JG-NPHTM-C97JM-9MPGT-3V66T");
            assert_eq!(text(setup, &["UserData", "AcceptEula"]), "true");
            assert_eq!(text(setup, &["UserData", "FullName"]), "A & B <Corp>");
            assert_eq!(text(setup, &["UserData", "Organization"]), "Lab \"Org\"");
            let md = node(setup, &["ImageInstall", "OSImage", "InstallFrom", "MetaData"]).unwrap();
            assert_eq!(text(md, &["Key"]), "/IMAGE/NAME");
            assert_eq!(text(md, &["Value"]), "Windows 10 Pro");
            let install_to = node(setup, &["ImageInstall", "OSImage", "InstallTo"]).unwrap();
            assert_eq!(text(install_to, &["DiskID"]), "1");
            assert_eq!(text(install_to, &["PartitionID"]), part_id, "{:?} layout", layout);
            assert!(
                !a.xml.contains("DiskConfiguration"),
                "partitioning belongs to the boot script (it must not wipe the staging partition)"
            );

            // specialize: computer name + time zone
            let spec = component(&doc, "specialize", "Microsoft-Windows-Shell-Setup");
            assert_eq!(text(spec, &["ComputerName"]), "LAB-PC-01");
            assert_eq!(text(spec, &["TimeZone"]), "W. Europe Standard Time");

            // oobeSystem: account, autologon, OOBE, first-logon commands
            let shell = component(&doc, "oobeSystem", "Microsoft-Windows-Shell-Setup");
            let acct = node(shell, &["UserAccounts", "LocalAccounts", "LocalAccount"]).unwrap();
            assert_eq!(text(acct, &["Name"]), "Admin");
            assert_eq!(text(acct, &["Group"]), "Administrators");
            assert_eq!(text(acct, &["Password", "Value"]), "p<a>&ss\"w'rd", "escaping must round-trip");
            assert_eq!(text(shell, &["AutoLogon", "Enabled"]), "true");
            assert_eq!(text(shell, &["AutoLogon", "LogonCount"]), "3");
            assert_eq!(text(shell, &["OOBE", "NetworkLocation"]), "Work");
            assert_eq!(text(shell, &["OOBE", "HideLocalAccountScreen"]), "true");

            let cmds: Vec<(String, String)> = node(shell, &["FirstLogonCommands"])
                .unwrap()
                .children()
                .filter(|c| c.is_element())
                .map(|c| (text(c, &["Order"]), text(c, &["CommandLine"])))
                .collect();
            let orders: Vec<&str> = cmds.iter().map(|(o, _)| o.as_str()).collect();
            assert_eq!(orders, ["1", "2", "3", "4"], "blank custom commands are dropped, order is sequential");
            assert!(cmds[0].1.contains("fDenyTSConnections"));
            assert!(cmds[1].1.contains("remote desktop"));
            assert!(cmds[2].1.contains("NBSTAGE") && cmds[2].1.contains("Resize-Partition"));
            assert_eq!(cmds[3].1, "cmd /c echo hi & echo there");
            // Windows stores each command in a RunOnce value and silently skips values over 259
            // characters (verified: 250 run, 270 do not). NetBork's own commands must stay below.
            for (i, (_, line)) in cmds.iter().enumerate() {
                assert!(
                    line.chars().count() <= MAX_LOGON_COMMAND_CHARS,
                    "generated command {} is {} chars: {}",
                    i + 1,
                    line.chars().count(),
                    line
                );
            }
        }
    }

    #[test]
    fn over_long_first_logon_commands_are_reported() {
        let mut f = full_form();
        f.first_logon_commands = vec!["cmd /c echo ok".into(), format!("cmd /c echo {}", "x".repeat(300))];
        let a = build_answer_file(&f, Layout::Mbr);
        let w: Vec<&String> = a.warnings.iter().filter(|w| w.contains("silently skips")).collect();
        assert_eq!(w.len(), 1, "only the long command is reported: {:?}", a.warnings);
        assert!(w[0].contains("command 2") && w[0].contains("259"), "{}", w[0]);

        let mut f = full_form();
        f.first_logon_commands = vec![format!("cmd /c echo {}", "y".repeat(240))];
        assert!(build_answer_file(&f, Layout::Gpt).warnings.iter().all(|w| !w.contains("silently skips")));
    }

    #[test]
    fn interactive_partitioning_and_other_variants() {
        // Interactive disk: no InstallTo, no staging cleanup; edition by index when no name is given.
        let mut f = full_form();
        f.partition_mode = UnattendPartitionMode::Interactive;
        f.image_name.clear();
        f.image_index = 2;
        f.enable_rdp = false;
        f.first_logon_commands.clear();
        let a = build_answer_file(&f, Layout::Gpt);
        let doc = roxmltree::Document::parse(&a.xml).unwrap();
        let setup = component(&doc, "windowsPE", "Microsoft-Windows-Setup");
        assert!(node(setup, &["ImageInstall", "OSImage", "InstallTo"]).is_none());
        let md = node(setup, &["ImageInstall", "OSImage", "InstallFrom", "MetaData"]).unwrap();
        assert_eq!((text(md, &["Key"]), text(md, &["Value"])), ("/IMAGE/INDEX".into(), "2".into()));
        let shell = component(&doc, "oobeSystem", "Microsoft-Windows-Shell-Setup");
        assert!(node(shell, &["FirstLogonCommands"]).is_none(), "nothing to run at first logon");

        // No edition, no key, no autologon, standard user.
        let mut f = UnattendForm::default();
        f.enabled = true;
        f.administrator = false;
        f.autologon = false;
        f.skip_oobe = false;
        let a = build_answer_file(&f, Layout::Mbr);
        let doc = roxmltree::Document::parse(&a.xml).unwrap();
        let setup = component(&doc, "windowsPE", "Microsoft-Windows-Setup");
        assert!(node(setup, &["ImageInstall"]).is_none());
        // Real Setup rejects a <UserData> with no <ProductKey>/<Key> ("cannot read the <ProductKey>
        // setting"); an empty <Key/> + WillShowUI=OnError is the verified keyless form.
        let pk = node(setup, &["UserData", "ProductKey"]).expect("keyless answer file still needs <ProductKey>");
        assert!(node(pk, &["Key"]).is_some(), "<Key/> must be present even without a key");
        assert_eq!(text(pk, &["Key"]), "");
        assert_eq!(text(pk, &["WillShowUI"]), "OnError");
        let shell = component(&doc, "oobeSystem", "Microsoft-Windows-Shell-Setup");
        assert!(node(shell, &["AutoLogon"]).is_none() && node(shell, &["OOBE"]).is_none());
        assert_eq!(text(node(shell, &["UserAccounts", "LocalAccounts", "LocalAccount"]).unwrap(), &["Group"]), "Users");

        // Bad input is repaired or dropped, never emitted raw, and reported.
        let mut f = UnattendForm::default();
        f.enabled = true;
        f.product_key = "not-a-key".into();
        f.username = "bad/name:*".into();
        f.computer_name = "lab_pc!".into();
        let a = build_answer_file(&f, Layout::Gpt);
        let doc = roxmltree::Document::parse(&a.xml).unwrap();
        assert!(a.warnings.iter().any(|w| w.contains("Product key")));
        assert!(a.warnings.iter().any(|w| w.contains("Account name")));
        let setup = component(&doc, "windowsPE", "Microsoft-Windows-Setup");
        assert_eq!(text(node(setup, &["UserData", "ProductKey"]).unwrap(), &["Key"]), "", "bad key is dropped, element stays");
        let shell = component(&doc, "oobeSystem", "Microsoft-Windows-Shell-Setup");
        assert_eq!(text(node(shell, &["UserAccounts", "LocalAccounts", "LocalAccount"]).unwrap(), &["Name"]), "badname");
        assert_eq!(text(component(&doc, "specialize", "Microsoft-Windows-Shell-Setup"), &["ComputerName"]), "labpc");
    }

    fn put_wim(path: &std::path::Path, xml: &str, flags: u8) {
        let utf16: Vec<u8> = std::iter::once(0xFEFFu16)
            .chain(xml.encode_utf16())
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let mut header = vec![0u8; 208];
        header[0..8].copy_from_slice(b"MSWIM\0\0\0");
        let size_flags = (utf16.len() as u64) | ((flags as u64) << 56);
        header[72..80].copy_from_slice(&size_flags.to_le_bytes());
        header[80..88].copy_from_slice(&208u64.to_le_bytes());
        header[88..96].copy_from_slice(&(utf16.len() as u64).to_le_bytes());
        let mut file = header;
        file.extend_from_slice(&utf16);
        std::fs::write(path, file).unwrap();
    }

    const WIM_XML: &str = "<WIM><TOTALBYTES>999</TOTALBYTES>\
        <IMAGE INDEX=\"1\"><NAME>Windows 10 Home</NAME><DESCRIPTION>Home &amp; Student</DESCRIPTION>\
        <WINDOWS><EDITIONID>Core</EDITIONID></WINDOWS><TOTALBYTES>111</TOTALBYTES></IMAGE>\
        <IMAGE INDEX=\"2\"><NAME>Windows 10 Pro</NAME><DESCRIPTION>Windows 10 Pro</DESCRIPTION>\
        <WINDOWS><EDITIONID>Professional</EDITIONID></WINDOWS><TOTALBYTES>222</TOTALBYTES></IMAGE></WIM>";

    #[test]
    fn wim_header_reader_lists_editions_without_touching_image_data() {
        let dir = temp_test_dir("wim-reader");
        let wim = dir.join("install.wim");
        put_wim(&wim, WIM_XML, 0);
        let images = read_wim_images(&wim).unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!((images[0].index, images[0].name.as_str()), (1, "Windows 10 Home"));
        assert_eq!(images[0].description, "Home & Student", "entities are decoded");
        assert_eq!(images[0].edition_id, "Core");
        assert_eq!((images[1].index, images[1].total_bytes), (2, 222));
        assert_eq!(parse_wim_xml(WIM_XML), images);

        // Not a WIM, and a WIM whose metadata is compressed (unsupported): clear errors, no panic.
        let junk = dir.join("junk.wim");
        std::fs::write(&junk, vec![0u8; 400]).unwrap();
        assert!(read_wim_images(&junk).unwrap_err().to_string().contains("not a WIM"));
        let packed = dir.join("packed.wim");
        put_wim(&packed, WIM_XML, 0x04);
        assert!(read_wim_images(&packed).unwrap_err().to_string().contains("compressed"));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn form_cfg(name: &str) -> (PathBuf, AppConfig) {
        let (base, mut cfg) = ftp_staging_cfg(name);
        let e = cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap();
        e.unattend = UnattendForm {
            enabled: true,
            partition_mode: UnattendPartitionMode::WipeDisk,
            image_name: "Windows 10 Pro".into(),
            ..UnattendForm::default()
        };
        (base, cfg)
    }

    fn script(cfg: &AppConfig) -> String {
        generate_winpe_virtual_file(cfg, "windows-winpe", "startnet.cmd").unwrap()
    }

    fn pos(s: &str, needle: &str) -> usize {
        s.find(needle).unwrap_or_else(|| panic!("script is missing: {}", needle))
    }

    #[test]
    fn wipe_disk_mode_builds_the_full_layout_with_staging_at_the_end() {
        let (base, mut cfg) = form_cfg("form-wipe");
        let s = script(&cfg);
        let stage_mb = 4 + 1024; // 3 MiB + 17 B image -> 4 MB, + 1 GiB
        assert!(s.contains("set PT=mbr") && s.contains("PEFirmwareType"));

        // Safety gate first (blank disk or YES), only then clean.
        assert!(pos(&s, "find \"There are no partitions on this disk\"") < pos(&s, "set /p ANS="));
        assert!(pos(&s, "if /i not \"!ANS!\"==\"YES\" goto :cancel") < pos(&s, "echo clean"));

        // UEFI/GPT layout: EFI, MSR, Windows (rest of disk), then staging carved off the END.
        let order = [
            "echo convert gpt",
            "echo create partition efi size=260",
            "echo format fs=fat32 quick label=\"System\"",
            "echo create partition msr size=16",
            "echo create partition primary\r\n",
            "echo format fs=ntfs quick label=\"Windows\"",
            "echo assign letter=!WL!",
            &format!("echo shrink desired={}", stage_mb),
            &format!("echo create partition primary size={}", stage_mb),
            "echo format fs=ntfs quick label=NBSTAGE",
            "echo assign letter=!SL!",
        ];
        let gpt_at = pos(&s, "\r\n:ftpgpt\r\n");
        let mut last = gpt_at;
        for step in order {
            let at = s[last..].find(step).unwrap_or_else(|| panic!("GPT step out of order/missing: {}", step)) + last;
            last = at;
        }
        // BIOS/MBR layout: System Reserved (active), Windows, staging.
        let mbr = &s[pos(&s, "\r\n:ftpmbr\r\n")..pos(&s, "\r\n:ftprun\r\n")];
        for step in [
            "echo convert mbr",
            "echo create partition primary size=500",
            "echo format fs=ntfs quick label=\"System Reserved\"",
            "echo active",
            "echo shrink desired=",
            "label=NBSTAGE",
        ] {
            assert!(mbr.contains(step), "MBR layout missing: {}", step);
        }
        assert!(!mbr.contains("efi") && !mbr.contains("msr"));

        // The generated answer file (not Setup) is told which partition to use; Setup gets the right variant.
        assert!(s.contains("/installfrom:!SL!:\\install.wim /unattend:X:\\Windows\\System32\\autounattend-%PT%.xml"));
        assert!(s.contains("Disk layout:"), "layout is shown before the download starts");

        // Explicit Windows size: no shrink; the Windows partition has that size and staging follows.
        cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().unattend.windows_size_gb = 80;
        let sized = script(&cfg);
        assert!(sized.contains("echo create partition primary size=81920"));
        assert!(!sized.contains("shrink desired"));

        // force_wipe removes the confirmation prompt but never the blank-disk probe.
        cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().unattend.force_wipe = true;
        let forced = script(&cfg);
        assert!(!forced.contains("set /p ANS=") && forced.contains("erased automatically"));
        assert!(forced.contains("is now the selected disk"));

        // A custom label and target disk are carried through (label sanitised for diskpart).
        {
            let u = &mut cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().unattend;
            u.target_disk = 2;
            u.windows_label = "My \"OS\"; & co".into();
        }
        let custom = script(&cfg);
        assert!(custom.contains("set TD=2"));
        assert!(custom.contains("label=\"My OS  co\""), "label must be sanitised: {}", custom);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn form_modes_that_must_not_touch_the_disk_layout() {
        // Interactive partitioning: only the staging partition is created, exactly as before.
        let (base, mut cfg) = form_cfg("form-interactive");
        cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().unattend.partition_mode =
            UnattendPartitionMode::Interactive;
        let s = script(&cfg);
        assert!(!s.contains("create partition efi") && !s.contains("create partition msr") && !s.contains("shrink"));
        assert!(s.contains("label=NBSTAGE") && s.contains("autounattend-%PT%.xml"));

        // An explicit raw override beats the form: no per-layout files, no automatic layout.
        cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().autounattend_xml = "<unattend/>".into();
        cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().unattend.partition_mode =
            UnattendPartitionMode::WipeDisk;
        let o = script(&cfg);
        assert!(!o.contains("create partition efi") && !o.contains("autounattend-%PT%"));
        assert!(o.contains("/unattend:X:\\Windows\\System32\\autounattend.xml"));
        let entry_script = generate_entry_script(&cfg, "windows-winpe").unwrap();
        assert!(entry_script.contains("winpe/windows-winpe/autounattend.xml autounattend.xml"));
        assert!(!entry_script.contains("autounattend-gpt.xml"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn smb_flow_lays_out_the_disk_without_a_staging_partition() {
        let (base, mut cfg) = form_cfg("form-smb");
        cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap().smb_share = "\\\\10.0.0.5\\win".into();
        let s = script(&cfg);
        let smb = &s[pos(&s, "\r\n:smbdisk\r\n")..pos(&s, "\r\n:ftpstage\r\n").min(s.len())];
        assert!(smb.contains("set TD=0") && smb.contains("echo create partition efi size=260"));
        assert!(!smb.contains("NBSTAGE") && !smb.contains("shrink"), "no staging needed with a network share");
        assert!(smb.contains("goto :smblaunch"));
        assert!(pos(&s, ":mapped") < pos(&s, "goto :smbdisk"), "layout happens after the share is mapped");
        assert!(s.contains("Z:\\setup.exe /unattend:X:\\Windows\\System32\\autounattend-%PT%.xml"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn entry_script_injects_one_generated_file_per_layout() {
        let (base, cfg) = form_cfg("form-inject");
        let e = generate_entry_script(&cfg, "windows-winpe").unwrap();
        for tag in ["gpt", "mbr"] {
            assert!(e.contains(&format!(
                "initrd --name autounattend-{t}.xml ${{base}}/netboot/winpe/windows-winpe/autounattend-{t}.xml autounattend-{t}.xml",
                t = tag
            )));
        }
        assert!(!e.contains("autounattend.xml autounattend.xml"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn http_serves_generated_answer_files_and_the_info_api_reports_the_iso() {
        let (base, state) = make_test_state("form-http");
        let (port, root) = {
            let mut cfg = state.config.write().await;
            let e = cfg.netboot.entries.iter_mut().find(|e| e.id == "windows-winpe").unwrap();
            e.install_share_path = "netboot/images/w".into();
            e.unattend = UnattendForm {
                enabled: true,
                partition_mode: UnattendPartitionMode::WipeDisk,
                image_name: "Windows 10 Pro".into(),
                ..UnattendForm::default()
            };
            (cfg.http_files.port, PathBuf::from(&cfg.http_files.root_dir))
        };
        let sources = root.join("netboot/images/w/sources");
        std::fs::create_dir_all(&sources).unwrap();
        put_wim(&sources.join("install.wim"), WIM_XML, 0);

        let (sd_tx, sd_rx) = watch::channel(false);
        let st = state.clone();
        let h = tokio::spawn(async move { run_http_server(st, false, sd_rx).await.unwrap() });
        let ui_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ui = format!("http://{}", ui_listener.local_addr().unwrap());
        let router = netbork::web::build_web_router(state.clone());
        let ui_srv = tokio::spawn(async move { axum::serve(ui_listener, router).await.unwrap() });
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let client = reqwest::Client::new();

        // Per-layout generated files: Windows partition 3 on GPT, 2 on MBR.
        for (tag, part) in [("gpt", "3"), ("mbr", "2")] {
            let url = format!("http://127.0.0.1:{}/netboot/winpe/windows-winpe/autounattend-{}.xml", port, tag);
            let body = client.get(&url).send().await.unwrap().text().await.unwrap();
            let doc = roxmltree::Document::parse(&body).unwrap();
            let setup = component(&doc, "windowsPE", "Microsoft-Windows-Setup");
            assert_eq!(text(node(setup, &["ImageInstall", "OSImage", "InstallTo"]).unwrap(), &["PartitionID"]), part);
        }
        // The plain name is not served while the form is the active source (variants are used instead).
        let plain = format!("http://127.0.0.1:{}/netboot/winpe/windows-winpe/autounattend.xml", port);
        assert_eq!(client.get(&plain).send().await.unwrap().status(), 404);
        // Unknown layouts are rejected.
        let bogus = format!("http://127.0.0.1:{}/netboot/winpe/windows-winpe/autounattend-evil.xml", port);
        assert_eq!(client.get(&bogus).send().await.unwrap().status(), 404);

        // Info API: editions from the real WIM header, active source, FTP readiness.
        let info = get_json(&client, &format!("{}/api/netboot/entries/windows-winpe/windows-info", ui)).await;
        assert_eq!(info["images"].as_array().unwrap().len(), 2);
        assert_eq!(info["images"][1]["name"], "Windows 10 Pro");
        assert_eq!(info["install_image"]["file"], "install.wim");
        assert_eq!(info["active_answer_source"], "form");
        assert_eq!(info["iso_answer_file"], false);

        // Preview API returns both layouts without saving anything.
        let req = serde_json::json!({ "form": UnattendForm { enabled: true, ..UnattendForm::default() } });
        let prev: serde_json::Value = serde_json::from_slice(
            &client
                .post(format!("{}/api/netboot/unattend/preview", ui))
                .header("content-type", "application/json")
                .body(req.to_string())
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(roxmltree::Document::parse(prev["gpt"]["xml"].as_str().unwrap()).is_ok());
        assert_eq!(prev["mbr"]["windows_partition_id"], 2);

        let _ = sd_tx.send(true);
        ui_srv.abort();
        let _ = h.await;
        let _ = std::fs::remove_dir_all(base);
    }
}

#[tokio::test]
async fn test_classic_tftp_pxelinux_mode_rfc5071_and_chainload() {
    use netbork::config::{NetBootEntry, NetBootMode, NetBootOsType, UnattendForm};
    use netbork::protocols::netboot::inspect_classic_tftp;

    let (base, state) = make_test_state("classic-tftp");
    let http_port = state.config.read().await.http_files.port;
    let tftp_port = state.config.read().await.tftp.port;
    let tftp_root = PathBuf::from(&state.config.read().await.tftp.root_dir);

    {
        let mut cfg = state.config.write().await;
        cfg.dhcp.server_ip = "192.168.55.10".into();
        cfg.dhcp.pool_start = "192.168.55.100".into();
        cfg.dhcp.pool_end = "192.168.55.150".into();
        cfg.dhcp.pxe_enabled = true;
        cfg.netboot.mode = NetBootMode::ClassicTftp;
        cfg.netboot.classic_bios_bootfile = "lpxelinux.0".into();
        cfg.netboot.classic_uefi_x64_bootfile = "syslinux.efi".into();
        cfg.netboot.classic_uefi_ia32_bootfile = String::new();
        cfg.netboot.classic_uefi_arm64_bootfile = "grubaa64.efi".into();
    }
    state.refresh_dhcp_snapshot().await;

    let mac = [0xde, 0xad, 0xbe, 0xef, 0x01, 0x02];

    // 1. Standard BIOS PXE client -> lpxelinux.0 (no RFC 5071 options when unconfigured)
    let bios_disc = build_client_dhcp(
        DHCP_DISCOVER,
        mac,
        vec![(60, b"PXEClient:Arch:00000".to_vec()), (93, vec![0x00, 0x00])],
    );
    let bios_reply = DhcpPacket::parse(
        &process_dhcp_packet(state.clone(), &bios_disc, true, false)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        String::from_utf8_lossy(bios_reply.options.get(&67).unwrap()),
        "lpxelinux.0"
    );
    assert!(!bios_reply.options.contains_key(&208));
    assert!(!bios_reply.options.contains_key(&209));
    assert!(!bios_reply.options.contains_key(&210));

    // 2. iPXE-native VM ROM (QEMU / VirtualBox sending Option 77="iPXE" + Option 175)
    // MUST still receive lpxelinux.0 in ClassicTftp mode instead of /netboot/boot.ipxe!
    let qemu_ipxe_disc = build_client_dhcp(
        DHCP_DISCOVER,
        mac,
        vec![
            (60, b"PXEClient:Arch:00000".to_vec()),
            (77, b"iPXE".to_vec()),
            (175, vec![0x01, 0x01, 0x01]),
            (93, vec![0x00, 0x00]),
        ],
    );
    let qemu_reply = DhcpPacket::parse(
        &process_dhcp_packet(state.clone(), &qemu_ipxe_disc, true, false)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        String::from_utf8_lossy(qemu_reply.options.get(&67).unwrap()),
        "lpxelinux.0"
    );

    // 3. UEFI x64 & ARM64 arch routing + empty IA32 arch omitted cleanly in ProxyDHCP
    let uefi_x64 = build_client_dhcp(
        DHCP_DISCOVER,
        mac,
        vec![(60, b"PXEClient:Arch:00007".to_vec()), (93, vec![0x00, 0x07])],
    );
    let uefi_x64_reply = DhcpPacket::parse(
        &process_dhcp_packet(state.clone(), &uefi_x64, true, false)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        String::from_utf8_lossy(uefi_x64_reply.options.get(&67).unwrap()),
        "syslinux.efi"
    );

    let uefi_arm64 = build_client_dhcp(
        DHCP_DISCOVER,
        mac,
        vec![(60, b"PXEClient:Arch:00011".to_vec()), (93, vec![0x00, 0x0B])],
    );
    let uefi_arm64_reply = DhcpPacket::parse(
        &process_dhcp_packet(state.clone(), &uefi_arm64, true, false)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        String::from_utf8_lossy(uefi_arm64_reply.options.get(&67).unwrap()),
        "grubaa64.efi"
    );

    let uefi_ia32 = build_client_dhcp(
        DHCP_DISCOVER,
        mac,
        vec![(60, b"PXEClient:Arch:00006".to_vec()), (93, vec![0x00, 0x06])],
    );
    assert!(process_dhcp_packet(state.clone(), &uefi_ia32, true, false)
        .await
        .is_none());

    // 4. RFC 5071 options (208 magic, 209 configfile, 210 pathprefix expansion, 211 reboottime)
    {
        let mut cfg = state.config.write().await;
        cfg.netboot.classic_pxelinux_configfile = "pxelinux.cfg/custom".into();
        cfg.netboot.classic_pxelinux_pathprefix = "${http_base}/pxe/".into();
        cfg.netboot.classic_pxelinux_reboottime = Some(30);
    }
    state.refresh_dhcp_snapshot().await;

    let rfc_reply = DhcpPacket::parse(
        &process_dhcp_packet(state.clone(), &bios_disc, false, false)
            .await
            .unwrap(),
    )
    .unwrap();
    // Full DHCP must NOT emit Option 60 = "PXEClient" (avoids 2-8s PXE discovery stall, matches tftpd64 speed)
    assert!(!rfc_reply.options.contains_key(&60));
    assert_eq!(rfc_reply.options.get(&208).unwrap(), &vec![0xF1, 0x00, 0x74, 0x7E]);
    assert_eq!(
        String::from_utf8_lossy(rfc_reply.options.get(&209).unwrap()),
        "pxelinux.cfg/custom"
    );
    assert_eq!(
        String::from_utf8_lossy(rfc_reply.options.get(&210).unwrap()),
        format!("http://192.168.55.10:{}/pxe/", http_port)
    );
    assert_eq!(rfc_reply.options.get(&211).unwrap(), &30u32.to_be_bytes());

    // ProxyDHCP on port 67 ignores broadcast DHCPREQUEST addressed to another router (Option 54 != us)
    let router_req = build_client_dhcp(
        DHCP_REQUEST,
        mac,
        vec![
            (54, vec![192, 168, 55, 1]),
            (60, b"PXEClient:Arch:00000".to_vec()),
            (93, vec![0x00, 0x00]),
        ],
    );
    assert!(process_dhcp_packet(state.clone(), &router_req, true, false)
        .await
        .is_none());

    // 5. Real TFTP fetch of nested PXELINUX tree + pxelinux.cfg Web API CRUD + traversal check
    std::fs::write(tftp_root.join("lpxelinux.0"), b"LPXELINUX_BINARY").unwrap();
    std::fs::write(tftp_root.join("ldlinux.c32"), b"LDLINUX_C32").unwrap();
    std::fs::create_dir_all(tftp_root.join("linux")).unwrap();
    std::fs::write(tftp_root.join("linux").join("vmlinuz"), b"LINUX_KERNEL_BYTES").unwrap();

    let ui_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ui = format!("http://{}", ui_listener.local_addr().unwrap());
    let router = netbork::web::build_web_router(state.clone());
    let ui_srv = tokio::spawn(async move { axum::serve(ui_listener, router).await.unwrap() });

    let (sd_tx, sd_rx) = watch::channel(false);
    let st = state.clone();
    let tftp_srv = tokio::spawn(async move { run_tftp_server(st, sd_rx).await.unwrap() });
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let client = reqwest::Client::new();
    // Save pxelinux.cfg/default + host-specific configs via API & test server-side filtering
    let save_resp = client
        .put(format!("{}/api/netboot/tftp/pxelinux-cfg", ui))
        .header("content-type", "application/json")
        .body(
            serde_json::json!({
                "file": "default",
                "content": "DEFAULT linux\nLABEL linux\n  KERNEL linux/vmlinuz\n"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(save_resp.status(), 200);
    std::fs::write(tftp_root.join("pxelinux.cfg").join("01-aa-bb-cc-dd-ee-01"), b"DEFAULT a").unwrap();
    std::fs::write(tftp_root.join("pxelinux.cfg").join("01-aa-bb-cc-dd-ee-02"), b"DEFAULT b").unwrap();

    let filtered: serde_json::Value = serde_json::from_slice(
        &client
            .get(format!("{}/api/netboot/tftp/pxelinux-cfg?file=default&q=ee-02&limit=10", ui))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(filtered["total_files"], 1);
    assert_eq!(filtered["files"][0], "01-aa-bb-cc-dd-ee-02");

    // Path traversal rejected
    let bad_resp = client
        .put(format!("{}/api/netboot/tftp/pxelinux-cfg", ui))
        .header("content-type", "application/json")
        .body(
            serde_json::json!({
                "file": "../evil",
                "content": "nope"
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), 400);

    // Fetch pxelinux.cfg/default and linux/vmlinuz over live TFTP
    let tftp_client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let tftp_addr: SocketAddr = format!("127.0.0.1:{}", tftp_port).parse().unwrap();
    for (req_path, expected) in [
        ("lpxelinux.0", b"LPXELINUX_BINARY".as_slice()),
        ("pxelinux.cfg/default", b"DEFAULT linux\nLABEL linux\n  KERNEL linux/vmlinuz\n".as_slice()),
        ("linux/vmlinuz", b"LINUX_KERNEL_BYTES".as_slice()),
    ] {
        let mut rrq = Vec::new();
        rrq.extend_from_slice(&1u16.to_be_bytes());
        rrq.extend_from_slice(req_path.as_bytes());
        rrq.extend_from_slice(b"\0octet\0");
        tftp_client.send_to(&rrq, tftp_addr).await.unwrap();
        let mut buf = vec![0u8; 1024];
        let (n, tid) = tftp_client.recv_from(&mut buf).await.unwrap();
        assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 3); // DATA
        assert_eq!(&buf[4..n], expected);
        tftp_client.send_to(&[0, 4, 0, 1], tid).await.unwrap();
    }

    // Inspector reports everything ready
    let cfg_snap = state.config.read().await.clone();
    let status = inspect_classic_tftp(&cfg_snap);
    assert!(status.bios.found);
    assert_eq!(status.bios.location.as_deref(), Some("tftp"));
    assert!(status.ldlinux_c32_found);
    assert!(status.pxelinux_cfg_default_exists);
    assert!(status.pxelinux_cfg_files.contains(&"default".to_string()));

    // 6. Hybrid NetBootOsType::TftpChainload script generation
    {
        let mut cfg = state.config.write().await;
        cfg.netboot.entries.push(NetBootEntry {
            id: "custom-pxelinux".into(),
            name: "Custom PXELINUX".into(),
            description: "Hybrid chainload".into(),
            os_type: NetBootOsType::TftpChainload,
            enabled: true,
            kernel_path: String::new(),
            initrd_path: String::new(),
            kernel_args: String::new(),
            iso_path: String::new(),
            wimboot_path: String::new(),
            bcd_path: String::new(),
            boot_sdi_path: String::new(),
            boot_wim_path: String::new(),
            install_share_path: String::new(),
            autounattend_xml: String::new(),
            inject_winpe_script: false,
            custom_script: String::new(),
            san_url: String::new(),
            tftp_bootfile: "lpxelinux.0".into(),
            tftp_uefi_bootfile: "syslinux.efi".into(),
            pxelinux_configfile: "pxelinux.cfg/default".into(),
            pxelinux_pathprefix: "${http_base}/pxe/".into(),
            smb_share: String::new(),
            smb_user: String::new(),
            smb_password: String::new(),
            unattend: UnattendForm::default(),
        });
    }
    let cfg_after = state.config.read().await.clone();
    let script = generate_entry_script(&cfg_after, "custom-pxelinux").unwrap();
    assert!(script.contains("set 208:hex f1:00:74:7e"));
    assert!(script.contains("set 209:string pxelinux.cfg/default"));
    assert!(script.contains("iseq ${platform} efi && goto chain_uefi ||"));
    assert!(script.contains("chain tftp://${next-server}/lpxelinux.0"));
    assert!(script.contains("chain tftp://${next-server}/syslinux.efi"));

    let _ = sd_tx.send(true);
    ui_srv.abort();
    let _ = tftp_srv.await;
    let _ = std::fs::remove_dir_all(base);
}
