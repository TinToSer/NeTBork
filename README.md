<div align="center">
  <a href="https://tintoser.github.io/NeTBork/">
    <img src="docs/assets/banner.svg" alt="NetBork — Ultrafast Standalone Portable Networking Suite" width="100%" />
  </a>

  <br/>

  <p>
    <a href="https://github.com/TinToSer/NeTBork/actions/workflows/ci.yml">
      <img src="https://github.com/TinToSer/NeTBork/actions/workflows/ci.yml/badge.svg" alt="CI Build & Tests" />
    </a>
    <a href="https://github.com/TinToSer/NeTBork/releases">
      <img src="https://img.shields.io/github/v/release/TinToSer/NeTBork?include_prereleases&color=22d3ee&label=Release" alt="Latest Release" />
    </a>
    <a href="https://tintoser.github.io/NeTBork/">
      <img src="https://img.shields.io/badge/Docs-Interactive%20Visual%20Guide-3b82f6?logo=readthedocs&logoColor=white" alt="Interactive Documentation" />
    </a>
    <a href="LICENSE">
      <img src="https://img.shields.io/badge/License-MIT-34d399" alt="MIT License" />
    </a>
    <img src="https://img.shields.io/badge/Rust-Tokio%20Async-f97316?logo=rust&logoColor=white" alt="Written in Rust" />
    <img src="https://img.shields.io/badge/Platforms-Windows%20%7C%20Linux%20%7C%20macOS-8b5cf6" alt="Cross-Platform" />
  </p>

  <h3>
    ⚡ One ~8.6 MB Portable Binary. Every Core Network Server.<br/>
    HTTP/S + WebDAV · FTP · Windowed TFTP · DNS · Zero-Alloc DHCPv4/ProxyDHCP · Linux &amp; Windows NetBoot · Embedded React Web UI
  </h3>

  <p>
    <a href="https://tintoser.github.io/NeTBork/"><strong>📚 Read the Exhaustive Graphical Docs</strong></a>
    &nbsp;·&nbsp;
    <a href="https://github.com/TinToSer/NeTBork/releases"><strong>⬇ Download Portable Executables</strong></a>
    &nbsp;·&nbsp;
    <a href="https://github.com/TinToSer/NeTBork/issues"><strong>🐛 Report Bug / Request Feature</strong></a>
  </p>
</div>

---

## Why NetBork?

Sysadmins, homelab builders, and bare-metal engineers normally have to stitch together five separate tools (`dnsmasq`, `tftpd64`, `FileZilla`, `iVentoy`, `Nginx`) with scattered config files, platform limitations, and zero real-time visibility.

**NetBork** packs **all 7 concurrent protocol engines + a pure-Rust ISO9660/UDF reader + pure-Rust TLS + a 60 FPS NOC Web Dashboard** into **one standalone portable executable** (~8.6 MB, zero DLLs, zero runtimes). Drop it on a USB drive or server, launch it, and your browser opens the live dashboard automatically at `http://127.0.0.1:6363`.

| Subsystem | Standards & Engine | Highlights |
|---|---|---|
| **HTTP / HTTPS + WebDAV** | HTTP/1.1, HTTP/2, RFC 4918 WebDAV, Pure-Rust `rustls` | Byte-Range `206` streaming, `ETag`, HTML index, native OS network drive mount (Windows Explorer, macOS Finder, Linux `davfs2`), auto-generated SAN self-signed TLS certs |
| **FTP Server** | RFC 959 + RFC 3659 (`MLSD`/`MLST`, `PASV`/`EPSV`, `REST`) | Async streaming, byte-offset resume, configurable passive range, anonymous + per-user chroot accounts |
| **Windowed TFTP** | RFC 1350 + RFC 2347/2348/2349 + **RFC 7440** | `blksize` up to 65464, `tsize`, **windowed pipelining up to 64x** (10x–40x faster PXE), >32 MB block rollover, virtual `bootloaders/` resolution |
| **DNS Server** | RFC 1035 UDP + TCP | Local authoritative zones (`A`, `AAAA`, `CNAME` chains, `MX`, `TXT`, `PTR`, `NS`, `SRV`, wildcards), **automatic DHCP lease A/PTR DNS**, lock-free `DashMap` TTL cache, domain blocklist sinkhole, live UI tester |
| **Zero-Alloc DHCPv4 & ProxyDHCP** | RFC 2131 + RFC 4578 PXE + UEFI HTTP Boot | **`5.23M offers/sec`** zero-alloc core, **`78.9 µs` live UDP p50 RTT**, `O(1)` allocator for 65k+ leases, **ProxyDHCP mode** (safe alongside your router), BIOS/UEFI x64/ARM64/iPXE/UEFI HTTP Boot auto-routing |
| **Universal Linux & Windows NetBoot** | iPXE + `wimboot` + **Pure-Rust ISO9660/Joliet & UDF** | Boots **Linux** (Ubuntu, Debian, Fedora, Arch, Alpine) & **Windows 10/11/Server/WinPE** over multi-gigabit HTTP with **in-memory `winpeshl.ini`, `startnet.cmd`, and `autounattend.xml` injection** (no offline WIM editing!), 1-click bootloader downloader, MAC auto-boot pinning |
| **Embedded 60 FPS Web UI** | React 19 + TypeScript + Tailwind + WebSockets (`rust-embed`) | Auto-opens on `:6363`, 1Hz live TX/RX bandwidth charts, independent Start/Stop/Restart service matrix, drag-and-drop File Explorer, **DOM-virtualized scrollbars for 10,000+ clients/records** |

---

## System Architecture

<p align="center">
  <img src="docs/assets/architecture.svg" alt="NetBork System Architecture" width="100%" />
</p>

---

## World-Class Zero-Alloc DHCPv4 Performance

Run the built-in live UDP benchmark yourself on any machine:

```bash
./netbork --bench-dhcp 10000
```

<p align="center">
  <img src="docs/assets/dhcp-internals.svg" alt="NetBork Zero-Alloc DHCPv4 Internals and 10k Benchmark" width="100%" />
</p>

| Metric (10,000 Unique MAC Clients, Release Binary) | Measured Result |
|---|---|
| **Zero-Alloc Engine Core Throughput** | **`5,236,425` offers/sec** (~191 ns per OFFER) |
| **Live End-to-End UDP `DISCOVER → OFFER` RTT** | **min `74.1 µs` · p50 `78.9 µs` · p95 `122.3 µs` · p99 `140.3 µs`** |
| **10,000-Client Lease Collisions / Packet Drops** | **`0` drops · `0` collisions** (8 MB kernel UDP buffers + debounced async persist) |

---

## Universal Linux & Windows NetBoot

<p align="center">
  <img src="docs/assets/netboot-flow.svg" alt="Universal Linux and Windows NetBoot Flow" width="100%" />
</p>

1. Open **NetBoot Studio** in the Web UI (`http://127.0.0.1:6363`) and click **Fetch Official** on `undionly.kpxe`, `ipxe.efi`, and `wimboot`.
2. Drag & drop any **Linux ISO** (Ubuntu, Debian, Fedora, Arch, Alpine) or **Windows 10/11/Server ISO (UDF)** into the **File Servers** tab.
3. Click **Inspect → Import to NetBoot Menu** — NetBork's built-in pure-Rust ISO9660/UDF reader extracts boot files automatically and builds the HTTP iPXE profile (including dynamic WinPE `startnet.cmd` & `autounattend.xml` injection for Windows!).
4. Set TFTP to UDP `69`, start **ProxyDHCP** (coexists safely with your existing LAN router) or **Full DHCPv4**, and PXE-boot any BIOS, UEFI x64, ARM64, or UEFI HTTP Boot machine.

---

## Quick Start

### Download Prebuilt Portable Binary

Grab the latest standalone executable from [**GitHub Releases**](https://github.com/TinToSer/NeTBork/releases) (or CI Artifacts):
- **Windows x86_64**: `netbork-windows-x86_64.exe`
- **Linux x86_64**: `netbork-linux-x86_64`
- **Linux ARM64**: `netbork-linux-aarch64`
- **macOS Apple Silicon / Intel**: `netbork-macos-aarch64` / `netbork-macos-x86_64`

```powershell
# Windows (opens http://127.0.0.1:6363 automatically)
.\netbork-windows-x86_64.exe
```

```bash
# Linux (optional: grant non-root bind for ports 53/67/69/80)
chmod +x netbork-linux-x86_64
sudo setcap 'cap_net_bind_service=+ep' ./netbork-linux-x86_64
./netbork-linux-x86_64 --no-browser
```

### CLI Options

```text
Usage: netbork [OPTIONS]

Options:
  -c, --config <CONFIG>            Path to TOML configuration file [default: netbork.toml]
      --ui-port <UI_PORT>          Override Web UI listening port [default: 6363]
      --http-port <HTTP_PORT>      Override HTTP/WebDAV file server port [default: 8000]
  -r, --root <ROOT>                Override primary shared file root directory
      --ip <IP>                    Override advertised LAN IP address
      --bench-dhcp [<CLIENTS>]     Run built-in live UDP DHCP OFFER/ACK speed benchmark [default: 5000]
      --no-browser                 Do not automatically open the Web Dashboard on startup
  -h, --help                       Print help
```

> **Privileged Ports Note:** Default ports (`6363` UI, `8000` HTTP/DAV, `2121` FTP, `6969` TFTP, `5353` DNS) require zero elevation for instant testing. For real hardware PXE/DHCP/LAN DNS, run as Administrator (Windows) or apply `cap_net_bind_service=+ep` (Linux) and configure TFTP `:69`, DNS `:53`, and DHCP/ProxyDHCP `:67`.

---

## Building from Source

Requires **Rust 1.80+** and **Node.js 20+**:

```bash
git clone https://github.com/TinToSer/NeTBork.git
cd NeTBork

# 1. Build embedded React + TypeScript Web UI
cd frontend && npm ci && npm run build && cd ..

# 2. Run all 7 live multi-protocol integration & stress tests
cargo test -- --nocapture

# 3. Compile optimized standalone single binary
cargo build --release
```

The portable binary is output to `target/release/netbork.exe` (Windows) or `target/release/netbork` (Linux/macOS).

---

## Documentation & Community

- **Interactive Graphical Documentation**: [https://tintoser.github.io/NeTBork/](https://tintoser.github.io/NeTBork/) — full SVG diagrams, WebDAV OS mount guides, DHCP option reference, Windows/Linux NetBoot recipes, `netbork.toml` schema, REST/WebSocket API reference, and firewall rules.
- **Contributing**: See [CONTRIBUTING.md](CONTRIBUTING.md).
- **Security**: See [SECURITY.md](SECURITY.md).
- **License**: Released under the [MIT License](LICENSE).

<div align="center">
  <br/>
  <strong>⭐ If NetBork saved you hours of lab or bare-metal provisioning setup, give the repo a star!</strong>
</div>
