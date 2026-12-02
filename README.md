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
| **Universal Linux & Windows NetBoot** | iPXE + `wimboot` + **Classic TFTP / PXELINUX** + **Pure-Rust ISO9660/Joliet & UDF** | Boots **Linux** (Ubuntu, Debian, Fedora, Arch, Alpine) & **Windows 10/11/Server/WinPE** over multi-gigabit HTTP with **in-memory `winpeshl.ini`, `startnet.cmd`, and `autounattend.xml` injection** (no offline WIM editing!), **1-click Classic TFTP / Custom PXE mode** (`lpxelinux.0`, `pxelinux.0`, `syslinux.efi`, `grubx64.efi`, RFC 5071 Options 208–211 & built-in `pxelinux.cfg` editor), hybrid TFTP chainloading, 1-click bootloader downloader, MAC auto-boot pinning |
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

## Built for PXE Boot Storms (Hundreds of Clients)

A classroom or rack powering on at once means hundreds of clients hitting DHCP, TFTP and HTTP in the same few seconds. NetBork is designed for that:

| Concern | How NetBork handles it |
|---|---|
| **DHCP storm** | Lock-light `O(1)` lease table + rotating allocator; **offered IPs are held for 60 s**, so DISCOVER retransmits get the same address and two clients are never offered the same IP |
| **TFTP storm** | Every transfer gets its own UDP socket (RFC 1350 TID); hot bootloaders (`ipxe.efi`, `undionly.kpxe`, `wimboot`...) are served from a **shared in-memory cache** (256 MiB budget, mtime-validated), so 300 clients cost one disk read |
| **HTTP storm** | Fully async Hyper server, 256 KiB streaming reads, Range/`206` support for `sanboot`, no global locks on the hot path |
| **Descriptor limits** | Raises the soft open-file limit to the hard limit at startup on Linux/macOS (the common 1024 default is easy to exhaust) and backs off instead of spinning when `accept()` fails |
| **Observability** | Every in-flight HTTP/TFTP/FTP transfer reports live byte progress (lock-free atomics) streamed to the dashboard once per second |

Validate it on your own hardware with the bundled load generator (against a running server):

```bash
cargo run --release --example netboot_loadtest -- \
  --tftp-clients 300 --tftp-file ipxe.efi \
  --http-clients 200 --http-path netboot/images/<entry>/casper/vmlinuz --http-path netboot/images/<entry>/casper/initrd
```

The test suite also runs **200 concurrent TFTP + 200 concurrent HTTP clients** with byte-exact verification, plus a **300-client DHCP boot storm**, on every CI run.

> For hundreds of DHCP clients, widen the pool: the generated default is `.100`–`.200` (101 addresses). Any range up to a `/16` works.

## Live Progress for Everything Slow

Long operations run as **background jobs** with byte-accurate progress, smoothed throughput, ETA, and **Cancel**: ISO imports (a full 4.8 GB Windows tree extracts in seconds and cleans up after itself if cancelled), official bootloader downloads, and multi-GB uploads (real upload progress via XHR). A global task tray, a page-top activity bar and per-card progress bars keep you informed on every tab, and jobs survive page reloads.

---

## Universal Linux & Windows NetBoot

<p align="center">
  <img src="docs/assets/netboot-flow.svg" alt="Universal Linux and Windows NetBoot Flow" width="100%" />
</p>

1. Open **NetBoot Studio** in the Web UI (`http://127.0.0.1:6363`) and click **Fetch Official** on `undionly.kpxe`, `ipxe.efi`, and `wimboot`.
2. Drag & drop any **Linux ISO** (Ubuntu, Debian, Fedora, Arch, Alpine) or **Windows 10/11/Server ISO (UDF)** into the **File Servers** tab.
3. Click **Inspect → Import to NetBoot Menu** — NetBork's built-in pure-Rust ISO9660/UDF reader extracts boot files automatically and builds the HTTP iPXE profile (including dynamic WinPE `startnet.cmd` & `autounattend.xml` injection for Windows!).
4. Set TFTP to UDP `69`, start **ProxyDHCP** (coexists safely with your existing LAN router) or **Full DHCPv4**, and PXE-boot any BIOS, UEFI x64, ARM64, or UEFI HTTP Boot machine.
5. **Windows installs:** WinPE boots straight from NetBork over HTTP, but stock WinPE cannot mount HTTP/WebDAV shares and ships no HTTP client. With nothing to configure, NetBork's boot script **stages the install image over FTP**: it creates a small NTFS partition on disk 0 (automatically only if the disk is blank, otherwise you must type `YES`), downloads `install.wim` from NetBork's own FTP server with WinPE's built-in `ftp.exe`, verifies the exact byte count and starts Windows Setup with `/installfrom`. **Customised ISOs are respected:** if the ISO carries its own `autounattend.xml` at its root (language, product key, edition, skipped OOBE, local account, first-logon scripts...), NetBork hands that exact file to Setup byte for byte, just as DVD or USB media would; an answer file pasted into the profile overrides it. The spare staging partition can be deleted afterwards. Prefer streaming without a download? Share the extracted ISO folder over SMB and enter its UNC path (plus optional read-only credentials) as the profile's **SMB Install Share**; it is tried first.
6. **ISO without an `autounattend.xml`? Fill in the form instead.** Edit a Windows profile and open **Unattended install**: NetBork reads the editions straight out of `install.wim`, and the form asks everything Setup would — edition, optional product key, language / keyboard / time zone, computer name, first local account (administrator, password, auto-logon, skip the first-run questions), Remote Desktop, extra first-logon commands — **and the disk layout**. Choose *Erase the disk and partition automatically* and NetBork builds the partitions itself (UEFI: EFI + MSR + Windows; BIOS: System Reserved + Windows; target disk, Windows size, label and partition sizes are all editable), then Setup installs without a single prompt; the temporary staging partition sits at the end of the disk and is removed at the first sign-in so `C:` grows back. The firmware type is detected on the client, so one profile serves UEFI and BIOS machines. A live preview shows the generated XML. Safety: a blank disk is formatted straight away, a disk that already holds partitions makes WinPE wait for you to type `YES` unless you tick *don't ask for confirmation* (lab / re-image use). Precedence: raw XML override > this form (when switched on) > the ISO's own `autounattend.xml`. Validated end to end with a real Windows 10 ISO in a VMware VM, blank disk to desktop with no prompts: partition layout, edition, local account, auto-logon, skipped first-run screens, and the staging partition removed with `C:` grown at first sign-in. First-logon commands must stay under 260 characters (Windows silently skips longer ones); the form warns you.

> **Hosts with several network adapters (VMware VMnets, Hyper-V/WSL switches, Docker):** on Windows, NetBork's DHCP/ProxyDHCP listens on each adapter separately, replies out of the adapter the client is on, and hands out *that adapter's* address as the boot server, so VMs on host-only, NAT or bridged virtual networks are served correctly. iPXE scripts use the address each client connected to unless you pin `netboot.http_base_url`. Two things to know: **ProxyDHCP only adds the boot file** — the network still needs a normal DHCP server to hand out IP addresses (your router, VMware's vmnet DHCP, or switch NetBork to **Full DHCP** with a pool on that network, in which case it serves only the adapter the pool belongs to); and on Linux/macOS NetBork still uses one socket for all adapters, so set the DHCP `bind_ip` if you need to pin it.

> Validated end-to-end in QEMU: Ubuntu 24.04.3 live server reaches its installer and Windows 10 1909 boots WinPE via `wimboot`, under both legacy BIOS (iPXE) and UEFI (`ipxe.efi`).

### Classic TFTP / Custom PXE (`lpxelinux.0`, `pxelinux.0`, `syslinux.efi`, `grubx64.efi`)

Prefer traditional Linux PXE booting straight from your TFTP directory (`pxelinux.cfg/default`, `vmlinuz`, `initrd`, `ldlinux.c32`)? NetBork supports it in two ways:

- **1-Click Classic TFTP / Custom PXE Mode:** Toggle **Classic TFTP / Custom PXE** at the top of **NetBoot Studio** to advertise per-architecture bootfiles (`lpxelinux.0`, `pxelinux.0`, `syslinux.efi`, `grubx64.efi`, etc.) directly over DHCP/ProxyDHCP → TFTP. Unlike iPXE Studio mode, it never hijacks iPXE-native VM ROMs (QEMU, KVM, Proxmox, VirtualBox) into `/netboot/boot.ipxe`. Includes live file readiness checks (`bootfile`, `ldlinux.c32`, UDP port `69`), optional **RFC 5071 DHCP Options 208–211** (`pxelinux.configfile`, `pxelinux.pathprefix` with `${http_base}` / `${server_ip}` expansion, `pxelinux.reboottime`), a drag-and-drop TFTP root uploader, and a **built-in `pxelinux.cfg` editor** (`default` + per-MAC `01-aa-bb-cc-dd-ee-ff`).
- **Hybrid `TFTP / PXELINUX Chainload` Profile:** Stay in **iPXE NetBoot Studio** and click **+ PXELINUX** to add a menu entry (or MAC-pinned auto-boot profile) that chainloads `lpxelinux.0` (BIOS) or `syslinux.efi` / `grubx64.efi` (UEFI) right alongside your Windows Unattended and Linux ISO profiles.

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
