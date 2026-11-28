# Contributing to NetBork

Thank you for your interest in contributing to **NetBork**! Every bug report, benchmark, protocol enhancement, NetBoot OS template, and documentation improvement helps make NetBork stronger.

## Development Workflow

1. Fork [TinToSer/NeTBork](https://github.com/TinToSer/NeTBork) and create a feature branch:
   ```bash
   git checkout -b feat/my-improvement
   ```
2. Build the embedded Web UI (if you changed anything in `frontend/`):
   ```bash
   cd frontend && npm ci && npm run build && cd ..
   ```
3. Run all live multi-protocol integration tests:
   ```bash
   cargo test -- --nocapture
   ```
4. If touching the DHCPv4/ProxyDHCP hot path, run the built-in benchmark in release mode to ensure zero regressions:
   ```bash
   cargo build --release
   ./target/release/netbork --bench-dhcp 10000
   ```
5. Open a Pull Request describing the change and test results.

## Design Principles

- **Single Portable Executable First**: Zero runtime dependencies, zero OpenSSL DLLs, zero external CLI requirements (`7z`, `bsdtar`, etc.).
- **Zero-Alloc Hot Paths**: Keep UDP packet paths (`dhcp.rs`, `dns.rs`, `tftp.rs`) allocation-free and non-blocking.
- **Scale to 10,000+ Clients**: All UI tables holding dynamic records should use `VirtualTable` with search and bounded scrollbars.
- **Cross-Platform Parity**: Every feature must build and pass tests on Windows, Linux, and macOS.
