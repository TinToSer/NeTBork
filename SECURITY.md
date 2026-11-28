# Security Policy

## Scope & Deployment Model

NetBork is designed as an ultra-fast, zero-friction portable networking workbench for **trusted private LANs, homelabs, provisioning networks, and air-gapped environments**.

- Do **not** expose NetBork's unauthenticated Web UI (`:6363`), writable WebDAV/FTP shares, or DHCP/DNS servers directly to the public internet without a firewall or VPN boundary.
- All file servers enforce canonical path-traversal jailing (`safe_join`) to prevent directory escape outside configured roots.

## Reporting a Vulnerability

If you discover a security vulnerability (such as path traversal, memory/DoS bug in a protocol parser, or privilege issue):

1. Please **do not** open a public GitHub issue with exploit details.
2. Use GitHub's private **Security Advisories** tab on `TinToSer/NeTBork` (`Security → Report a vulnerability`), or contact the maintainer privately.
3. Include reproduction steps, affected protocol/version, and suggested fix if known.
