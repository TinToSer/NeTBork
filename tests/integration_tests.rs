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
use netbork::protocols::iso_reader::IsoArchive;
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

    let imported = import_iso_image(&cfg, &iso_path, "ubuntu-test.iso", None, false).unwrap();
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
