use crate::config::{AppConfig, NetBootEntry, NetBootOsType};
use crate::net_utils::normalize_mac;
use crate::protocols::iso_reader::{IsoArchive, IsoInspectionResult, ProgressSink};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootloaderAssetInfo {
    pub filename: String,
    pub label: String,
    pub arch: String,
    pub description: String,
    pub download_url: String,
    pub installed: bool,
    pub size_bytes: Option<u64>,
    pub sha256: Option<String>,
}

pub fn known_bootloaders() -> Vec<(&'static str, &'static str, &'static str, &'static str, &'static str)> {
    vec![
        (
            "undionly.kpxe",
            "iPXE Legacy BIOS (UNDI)",
            "BIOS x86",
            "Chainloads iPXE on Legacy BIOS machines using the NIC's UNDI driver",
            "https://boot.ipxe.org/undionly.kpxe",
        ),
        (
            "ipxe.efi",
            "iPXE UEFI x86_64 (Full)",
            "UEFI x64",
            "Full-featured UEFI x86_64 iPXE bootloader with native NIC drivers + HTTP/HTTPS",
            "https://boot.ipxe.org/x86_64-efi/ipxe.efi",
        ),
        (
            "snponly.efi",
            "iPXE UEFI x86_64 (SNP-only)",
            "UEFI x64",
            "Lightweight UEFI x86_64 iPXE using the motherboard's UEFI SNP network stack",
            "https://boot.ipxe.org/x86_64-efi/snponly.efi",
        ),
        (
            "ipxe-arm64.efi",
            "iPXE UEFI ARM64",
            "UEFI ARM64",
            "UEFI ARM64 iPXE bootloader (Raspberry Pi UEFI, Ampere, ARM servers)",
            "https://boot.ipxe.org/arm64-efi/ipxe.efi",
        ),
        (
            "wimboot",
            "iPXE wimboot (Windows BIOS+UEFI)",
            "Windows BIOS/UEFI",
            "Boots Windows PE & Windows 10/11/Server WIMs over ultra-fast HTTP with in-memory script injection",
            "https://github.com/ipxe/wimboot/releases/latest/download/wimboot",
        ),
    ]
}

pub fn list_bootloader_assets(cfg: &AppConfig) -> Vec<BootloaderAssetInfo> {
    let dir = cfg.bootloaders_dir();
    known_bootloaders()
        .into_iter()
        .map(|(filename, label, arch, description, url)| {
            let path = dir.join(filename);
            let (installed, size_bytes, sha256) = if path.is_file() {
                let meta = std::fs::metadata(&path).ok();
                let size = meta.map(|m| m.len());
                let hash = std::fs::read(&path).ok().map(|data| {
                    let mut h = Sha256::new();
                    h.update(&data);
                    hex::encode(h.finalize())
                });
                (true, size, hash)
            } else {
                (false, None, None)
            };
            BootloaderAssetInfo {
                filename: filename.to_string(),
                label: label.to_string(),
                arch: arch.to_string(),
                description: description.to_string(),
                download_url: url.to_string(),
                installed,
                size_bytes,
                sha256,
            }
        })
        .collect()
}

pub fn is_known_bootloader(filename: &str) -> bool {
    known_bootloaders().iter().any(|(f, ..)| *f == filename)
}

pub async fn download_bootloader_asset(
    cfg: &AppConfig,
    filename: &str,
    progress: &dyn ProgressSink,
) -> Result<BootloaderAssetInfo> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;

    let (_, _, _, _, url) = known_bootloaders()
        .into_iter()
        .find(|(f, _, _, _, _)| *f == filename)
        .ok_or_else(|| anyhow!("Unknown bootloader asset '{}'", filename))?;

    let dir = cfg.bootloaders_dir();
    tokio::fs::create_dir_all(&dir).await?;

    let client = reqwest::Client::builder()
        .user_agent(concat!("NetBork/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(300))
        .build()?;
    progress.begin_item(url);
    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("Failed to fetch {}", url))?;
    if !resp.status().is_success() {
        return Err(anyhow!("Download failed with HTTP {}", resp.status()));
    }
    progress.set_total(resp.content_length().unwrap_or(0), 1);

    // Stream to a temp file and atomically rename, so PXE clients never see a torn bootloader.
    let dest = dir.join(filename);
    let tmp = dir.join(format!(".{}.part", filename));
    let mut out = tokio::fs::File::create(&tmp).await?;
    let mut stream = resp.bytes_stream();
    let stream_res: Result<()> = async {
        while let Some(chunk) = stream.next().await {
            if progress.is_cancelled() {
                return Err(anyhow!("Download cancelled"));
            }
            let chunk = chunk?;
            out.write_all(&chunk).await?;
            progress.add_bytes(chunk.len() as u64);
        }
        out.flush().await?;
        Ok(())
    }
    .await;
    drop(out);
    if let Err(e) = stream_res {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    tokio::fs::rename(&tmp, &dest).await?;
    progress.finish_item();

    list_bootloader_assets(cfg)
        .into_iter()
        .find(|a| a.filename == filename)
        .ok_or_else(|| anyhow!("Asset verification failed"))
}

fn parse_query_params(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let dk = percent_encoding::percent_decode_str(k)
                .decode_utf8_lossy()
                .to_lowercase();
            let dv = percent_encoding::percent_decode_str(v)
                .decode_utf8_lossy()
                .into_owned();
            map.insert(dk, dv);
        }
    }
    map
}

fn clean_http_rel(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches('/').to_string()
}

/// Generates the dynamic master iPXE menu script (`/netboot/boot.ipxe`).
/// Automatically honours per-MAC boot pinning so specific machines can auto-boot straight into Linux or Windows!
pub fn generate_ipxe_menu(cfg: &AppConfig, query: &str) -> String {
    let base = cfg.effective_http_base_url();
    let params = parse_query_params(query);

    // Check MAC auto-boot pinning (explicit mac_bindings or DHCP reservation boot_entry_id)
    if let Some(raw_mac) = params.get("mac") {
        if let Some(norm_mac) = normalize_mac(raw_mac) {
            let pinned_id = cfg
                .netboot
                .mac_bindings
                .iter()
                .find(|b| normalize_mac(&b.mac).as_deref() == Some(norm_mac.as_str()))
                .map(|b| b.entry_id.clone())
                .or_else(|| {
                    cfg.dhcp
                        .reservations
                        .iter()
                        .find(|r| normalize_mac(&r.mac).as_deref() == Some(norm_mac.as_str()))
                        .and_then(|r| r.boot_entry_id.clone())
                });

            if let Some(entry_id) = pinned_id {
                if let Some(script) = generate_entry_script(cfg, &entry_id) {
                    return format!(
                        "#!ipxe\n# Auto-booting pinned profile '{}' for MAC {}\necho NetBork: Auto-booting pinned profile {} for {}...\n{}",
                        entry_id,
                        norm_mac,
                        entry_id,
                        norm_mac,
                        script.strip_prefix("#!ipxe\n").unwrap_or(&script)
                    );
                }
            }
        }
    }

    let enabled_entries: Vec<&NetBootEntry> = cfg
        .netboot
        .entries
        .iter()
        .filter(|e| e.enabled)
        .collect();

    let default_id = cfg
        .netboot
        .default_entry_id
        .clone()
        .filter(|id| enabled_entries.iter().any(|e| &e.id == id))
        .or_else(|| enabled_entries.first().map(|e| e.id.clone()))
        .unwrap_or_else(|| "exit_local".to_string());

    let mut out = String::new();
    out.push_str("#!ipxe\n");
    out.push_str(&format!("set netbork-base {}\n", base));
    out.push_str("set menu-timeout ");
    out.push_str(&cfg.netboot.menu_timeout_ms.to_string());
    out.push('\n');
    out.push_str(&format!("set menu-default {}\n\n", sanitize_label(&default_id)));

    out.push_str(":start\n");
    out.push_str(&format!(
        "menu {} [IP: ${{net0/ip}} - MAC: ${{net0/mac}} - Arch: ${{buildarch}}/${{platform}}]\n",
        cfg.netboot.menu_title
    ));

    // Group entries visually in iPXE menu
    let mut has_linux = false;
    let mut has_windows = false;
    let mut has_other = false;

    for e in &enabled_entries {
        match e.os_type {
            NetBootOsType::LinuxKernel | NetBootOsType::LinuxLiveIso => has_linux = true,
            NetBootOsType::WindowsWimboot | NetBootOsType::WindowsPeSetup => has_windows = true,
            _ => has_other = true,
        }
    }

    if has_linux {
        out.push_str("item --gap -- -------------------- Linux NetBoot --------------------\n");
        for e in enabled_entries
            .iter()
            .filter(|e| matches!(e.os_type, NetBootOsType::LinuxKernel | NetBootOsType::LinuxLiveIso))
        {
            out.push_str(&format!("item {} {}\n", sanitize_label(&e.id), e.name));
        }
    }
    if has_windows {
        out.push_str("item --gap -- ------------------- Windows NetBoot -------------------\n");
        for e in enabled_entries
            .iter()
            .filter(|e| matches!(e.os_type, NetBootOsType::WindowsWimboot | NetBootOsType::WindowsPeSetup))
        {
            out.push_str(&format!("item {} {}\n", sanitize_label(&e.id), e.name));
        }
    }
    if has_other {
        out.push_str("item --gap -- ------------------- General / Boot --------------------\n");
        for e in enabled_entries.iter().filter(|e| {
            !matches!(
                e.os_type,
                NetBootOsType::LinuxKernel
                    | NetBootOsType::LinuxLiveIso
                    | NetBootOsType::WindowsWimboot
                    | NetBootOsType::WindowsPeSetup
            )
        }) {
            out.push_str(&format!("item {} {}\n", sanitize_label(&e.id), e.name));
        }
    }

    out.push_str("item --gap -- ----------------------- Tools -------------------------\n");
    out.push_str("item netbork_shell   iPXE Interactive Shell\n");
    out.push_str("item netbork_info    Show Network Interfaces & Routes\n");
    out.push_str("item netbork_reboot  Reboot System\n");
    out.push_str("item exit_local     Exit PXE -> Boot Local Disk\n");
    out.push_str(
        "choose --timeout ${menu-timeout} --default ${menu-default} selected || goto exit_local\n",
    );
    out.push_str("goto ${selected}\n\n");

    for e in &enabled_entries {
        let lbl = sanitize_label(&e.id);
        out.push_str(&format!(":{}\n", lbl));
        out.push_str(&format!(
            "chain ${{netbork-base}}/netboot/entry/{}.ipxe || goto failed\n\n",
            e.id
        ));
    }

    out.push_str(":netbork_shell\n");
    out.push_str("echo Entering iPXE shell (type 'exit' to return to menu)...\n");
    out.push_str("shell\n");
    out.push_str("goto start\n\n");

    out.push_str(":netbork_info\n");
    out.push_str("ifstat\n");
    out.push_str("route\n");
    out.push_str("prompt Press any key to return to NetBork menu...\n");
    out.push_str("goto start\n\n");

    out.push_str(":netbork_reboot\n");
    out.push_str("reboot\n\n");

    out.push_str(":exit_local\n");
    out.push_str("exit 0\n\n");

    out.push_str(":failed\n");
    out.push_str("echo Boot failed! Press any key to return to menu...\n");
    out.push_str("prompt\n");
    out.push_str("goto start\n");

    out
}

/// Generates an executable iPXE script for a specific NetBoot entry.
pub fn generate_entry_script(cfg: &AppConfig, entry_id: &str) -> Option<String> {
    let entry = cfg.netboot.entries.iter().find(|e| e.id == entry_id)?;
    let base = cfg.effective_http_base_url();

    let mut s = String::new();
    s.push_str("#!ipxe\n");
    s.push_str(&format!("set base {}\n", base));
    s.push_str(&format!("echo NetBork launching: {}\n", entry.name));

    match entry.os_type {
        NetBootOsType::LocalDisk => {
            s.push_str("exit 0\n");
        }
        NetBootOsType::LinuxKernel => {
            let k = clean_http_rel(&entry.kernel_path);
            let i = clean_http_rel(&entry.initrd_path);
            let initrd_name = i.rsplit('/').next().unwrap_or("initrd");
            let args = entry.kernel_args.replace("${base}", &base);
            if !i.is_empty() {
                s.push_str(&format!(
                    "kernel ${{base}}/{} initrd={} {}\n",
                    k, initrd_name, args
                ));
                s.push_str(&format!("initrd --name {} ${{base}}/{}\n", initrd_name, i));
            } else {
                s.push_str(&format!("kernel ${{base}}/{} {}\n", k, args));
            }
            s.push_str("boot\n");
        }
        NetBootOsType::LinuxLiveIso => {
            if !entry.kernel_path.trim().is_empty() {
                let k = clean_http_rel(&entry.kernel_path);
                let i = clean_http_rel(&entry.initrd_path);
                let iso = clean_http_rel(&entry.iso_path);
                let initrd_name = i.rsplit('/').next().unwrap_or("initrd");
                let iso_url = format!("{}/{}", base, iso);
                let args = entry
                    .kernel_args
                    .replace("${base}", &base)
                    .replace("${iso_url}", &iso_url);
                s.push_str(&format!(
                    "kernel ${{base}}/{} initrd={} {}\n",
                    k, initrd_name, args
                ));
                if !i.is_empty() {
                    s.push_str(&format!("initrd --name {} ${{base}}/{}\n", initrd_name, i));
                }
                s.push_str("boot\n");
            } else {
                let iso = clean_http_rel(&entry.iso_path);
                s.push_str(&format!(
                    "sanboot --no-describe --drive 0x80 ${{base}}/{}\n",
                    iso
                ));
            }
        }
        NetBootOsType::WindowsWimboot => {
            let wimboot = if entry.wimboot_path.trim().is_empty() {
                "bootloaders/wimboot".to_string()
            } else {
                clean_http_rel(&entry.wimboot_path)
            };
            let bcd = clean_http_rel(&entry.bcd_path);
            let sdi = clean_http_rel(&entry.boot_sdi_path);
            let wim = clean_http_rel(&entry.boot_wim_path);

            s.push_str(&format!("kernel ${{base}}/{}\n", wimboot));
            if !bcd.is_empty() {
                s.push_str(&format!("initrd --name BCD ${{base}}/{} BCD\n", bcd));
            }
            if !sdi.is_empty() {
                s.push_str(&format!("initrd --name boot.sdi ${{base}}/{} boot.sdi\n", sdi));
            }
            s.push_str(&format!("initrd --name boot.wim ${{base}}/{} boot.wim\n", wim));
            s.push_str("boot\n");
        }
        NetBootOsType::WindowsPeSetup => {
            let wimboot = if entry.wimboot_path.trim().is_empty() {
                "bootloaders/wimboot".to_string()
            } else {
                clean_http_rel(&entry.wimboot_path)
            };
            let bcd = clean_http_rel(&entry.bcd_path);
            let sdi = clean_http_rel(&entry.boot_sdi_path);
            let wim = clean_http_rel(&entry.boot_wim_path);

            s.push_str(&format!("kernel ${{base}}/{}\n", wimboot));
            if entry.inject_winpe_script {
                s.push_str(&format!(
                    "initrd --name winpeshl.ini ${{base}}/netboot/winpe/{}/winpeshl.ini winpeshl.ini\n",
                    entry.id
                ));
                s.push_str(&format!(
                    "initrd --name startnet.cmd ${{base}}/netboot/winpe/{}/startnet.cmd startnet.cmd\n",
                    entry.id
                ));
            }
            if !entry.autounattend_xml.trim().is_empty() {
                s.push_str(&format!(
                    "initrd --name autounattend.xml ${{base}}/netboot/winpe/{}/autounattend.xml autounattend.xml\n",
                    entry.id
                ));
            }
            if !bcd.is_empty() {
                s.push_str(&format!("initrd --name BCD ${{base}}/{} BCD\n", bcd));
            }
            if !sdi.is_empty() {
                s.push_str(&format!("initrd --name boot.sdi ${{base}}/{} boot.sdi\n", sdi));
            }
            s.push_str(&format!("initrd --name boot.wim ${{base}}/{} boot.wim\n", wim));
            s.push_str("boot\n");
        }
        NetBootOsType::SanBoot => {
            s.push_str(&format!("sanboot --no-describe {}\n", entry.san_url.trim()));
        }
        NetBootOsType::CustomIpxe => {
            let body = entry
                .custom_script
                .trim()
                .strip_prefix("#!ipxe")
                .unwrap_or(entry.custom_script.trim());
            s.push_str(body.trim_start());
            s.push('\n');
        }
    }

    Some(s)
}

/// Generates dynamic virtual WinPE startup files (`winpeshl.ini`, `startnet.cmd`, `autounattend.xml`)
/// that `wimboot` injects directly into `X:\Windows\System32\` in RAM without editing `boot.wim`.
pub fn generate_winpe_virtual_file(cfg: &AppConfig, entry_id: &str, filename: &str) -> Option<String> {
    let entry = cfg.netboot.entries.iter().find(|e| e.id == entry_id)?;
    let base = cfg.effective_http_base_url();
    let share_rel = clean_http_rel(&entry.install_share_path);
    let share_url = format!("{}/{}", base, share_rel);

    match filename.to_lowercase().as_str() {
        "winpeshl.ini" => Some("[LaunchApps]\r\n\"startnet.cmd\"\r\n".to_string()),
        "startnet.cmd" => {
            let unattend_flag = if !entry.autounattend_xml.trim().is_empty() {
                " /unattend:X:\\Windows\\System32\\autounattend.xml"
            } else {
                ""
            };
            // Stock WinPE has no WebClient service (so no WebDAV mounts) and no HTTP client
            // (no curl/PowerShell/bitsadmin) — verified on real Windows 10 PE. An SMB share is
            // the reliable network install source, so it is tried first when configured.
            let smb = entry.smb_share.trim().replace('/', "\\");
            let smb_block = if smb.is_empty() {
                String::new()
            } else {
                let creds = if entry.smb_user.trim().is_empty() {
                    String::new()
                } else {
                    format!(
                        " \"{}\" /user:\"{}\"",
                        cmd_quoted(&entry.smb_password),
                        cmd_quoted(entry.smb_user.trim())
                    )
                };
                format!(
                    "echo Mapping SMB installation source {echo_smb} to Z: ...\r\n\
                     net use Z: \"{smb}\"{creds} /persistent:no\r\n\
                     dir Z:\\ >nul 2>&1\r\n\
                     if not errorlevel 1 goto :mapped\r\n\
                     echo [WARN] SMB mapping failed; trying WebDAV next.\r\n",
                    echo_smb = cmd_echo(&smb),
                    smb = cmd_quoted(&smb),
                    creds = creds
                )
            };
            let share_hint = if share_rel.is_empty() {
                "the extracted ISO root".to_string()
            } else {
                format!("[NetBork shared files]\\{}", share_rel.replace('/', "\\"))
            };
            let cmd = format!(
                "@echo off\r\n\
                 echo ============================================================\r\n\
                 echo   NetBork Windows Network Setup Bootstrapper\r\n\
                 echo   Profile: {name}\r\n\
                 echo ============================================================\r\n\
                 echo Initializing WinPE network stack...\r\n\
                 wpeinit\r\n\
                 ping -n 4 127.0.0.1 >nul\r\n\
                 {smb_block}\
                 echo Trying NetBork WebDAV source {echo_url} ...\r\n\
                 net use Z: \"{url}\" /persistent:no >nul 2>&1\r\n\
                 dir Z:\\ >nul 2>&1\r\n\
                 if not errorlevel 1 goto :mapped\r\n\
                 goto :nosource\r\n\
                 :mapped\r\n\
                 if exist Z:\\setup.exe (\r\n\
                     echo Launching Windows Setup from Z:\\setup.exe ...\r\n\
                     Z:\\setup.exe{unattend}\r\n\
                     goto :eof\r\n\
                 )\r\n\
                 if exist Z:\\sources\\setup.exe (\r\n\
                     echo Launching Windows Setup from Z:\\sources\\setup.exe ...\r\n\
                     Z:\\sources\\setup.exe{unattend}\r\n\
                     goto :eof\r\n\
                 )\r\n\
                 echo [WARN] Z: is mapped but has no setup.exe - point the share at the extracted ISO root.\r\n\
                 goto :shell\r\n\
                 :nosource\r\n\
                 echo.\r\n\
                 echo [INFO] No Windows installation source could be mapped.\r\n\
                 echo        Stock WinPE cannot mount HTTP/WebDAV shares and has no HTTP client.\r\n\
                 echo        Share this folder over SMB: {hint}\r\n\
                 echo        then set the SMB install share on this NetBork profile, or map it by hand:\r\n\
                 echo            net use Z: \\\\SERVER\\SHARE   then   Z:\\setup.exe\r\n\
                 :shell\r\n\
                 echo Dropping to interactive WinPE command prompt...\r\n\
                 cmd.exe\r\n",
                name = cmd_echo(&entry.name),
                smb_block = smb_block,
                echo_url = cmd_echo(&share_url),
                url = cmd_quoted(&share_url),
                hint = cmd_echo(&share_hint),
                unattend = unattend_flag
            );
            Some(cmd)
        }
        "autounattend.xml" => {
            if entry.autounattend_xml.trim().is_empty() {
                None
            } else {
                Some(entry.autounattend_xml.clone())
            }
        }
        _ => None,
    }
}

/// Escapes text for an unquoted `echo` in a .cmd file (metacharacters + `%` expansion).
fn cmd_echo(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '^' | '&' | '|' | '<' | '>' | '(' | ')' => {
                out.push('^');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            '\r' | '\n' => {}
            _ => out.push(c),
        }
    }
    out
}

/// Escapes text placed inside double quotes in a .cmd file (only `%` expands there; `"` can't be nested).
fn cmd_quoted(s: &str) -> String {
    s.replace('"', "").replace('%', "%%").replace(['\r', '\n'], "")
}

fn sanitize_label(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    if cleaned.is_empty() {
        "entry".to_string()
    } else {
        cleaned
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsoImportResult {
    pub inspection: IsoInspectionResult,
    pub extracted_dir: String,
    pub extracted_files: usize,
    pub extracted_bytes: u64,
    pub created_entry: NetBootEntry,
}

/// Inspects an ISO image (Linux ISO9660/Joliet or Windows UDF), extracts boot files (or full tree),
/// and produces a ready-to-boot `NetBootEntry`.
pub fn import_iso_image(
    cfg: &AppConfig,
    iso_fs_path: &Path,
    iso_virtual_rel: &str,
    entry_name: Option<String>,
    extract_full_tree: bool,
    progress: &dyn ProgressSink,
) -> Result<IsoImportResult> {
    let filename = iso_fs_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image.iso".to_string());

    progress.begin_item("Reading ISO directory tree");
    let mut archive = IsoArchive::open(iso_fs_path)?;
    let inspection = archive.inspect(&filename);

    let base_slug: String = filename
        .trim_end_matches(".iso")
        .trim_end_matches(".ISO")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let slug = format!(
        "{}-{}",
        base_slug.trim_matches('-'),
        &Uuid::new_v4().to_string()[..6]
    );

    let rel_dir = format!("netboot/images/{}", slug);
    let dest_dir = Path::new(&cfg.http_files.root_dir).join(&rel_dir);
    std::fs::create_dir_all(&dest_dir)?;

    let mut extracted_files = 0usize;
    let mut extracted_bytes = 0u64;

    let extraction: Result<()> = (|| {
        if extract_full_tree {
            let (c, b) = archive.extract_all_with_progress(&dest_dir, progress)?;
            extracted_files = c;
            extracted_bytes = b;
        } else {
            let candidates: Vec<&str> = [
                inspection.detected_boot_files.kernel.as_deref(),
                inspection.detected_boot_files.initrd.as_deref(),
                inspection.detected_boot_files.bcd.as_deref(),
                inspection.detected_boot_files.boot_sdi.as_deref(),
                inspection.detected_boot_files.boot_wim.as_deref(),
            ]
            .into_iter()
            .flatten()
            .collect();
            let total: u64 = candidates.iter().filter_map(|p| archive.file_size(p)).sum();
            progress.set_total(total, candidates.len() as u64);
            for p in candidates {
                if progress.is_cancelled() {
                    return Err(anyhow!("Import cancelled"));
                }
                let target = dest_dir.join(p.trim_start_matches('/'));
                match archive.extract_file_with_progress(p, &target, progress) {
                    Ok(n) => {
                        extracted_files += 1;
                        extracted_bytes += n;
                    }
                    Err(e) if progress.is_cancelled() => return Err(e),
                    Err(e) => tracing::warn!("Skipping '{}' from {}: {:#}", p, filename, e),
                }
            }
        }
        Ok(())
    })();

    if let Err(e) = extraction {
        // Never leave half-extracted multi-GB trees behind on cancel/failure.
        let _ = std::fs::remove_dir_all(&dest_dir);
        return Err(e);
    }

    let display_name = entry_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if !inspection.volume_label.is_empty() {
                format!("{} ({})", inspection.volume_label, inspection.detected_os)
            } else {
                filename.clone()
            }
        });

    let created_entry = if inspection.detected_os == "windows" {
        let bcd_rel = inspection
            .detected_boot_files
            .bcd
            .as_ref()
            .map(|p| format!("{}/{}", rel_dir, p.trim_start_matches('/')))
            .unwrap_or_default();
        let sdi_rel = inspection
            .detected_boot_files
            .boot_sdi
            .as_ref()
            .map(|p| format!("{}/{}", rel_dir, p.trim_start_matches('/')))
            .unwrap_or_default();
        let wim_rel = inspection
            .detected_boot_files
            .boot_wim
            .as_ref()
            .map(|p| format!("{}/{}", rel_dir, p.trim_start_matches('/')))
            .unwrap_or_default();

        NetBootEntry {
            id: slug.clone(),
            name: display_name,
            description: format!("Auto-imported Windows ISO ({})", filename),
            os_type: if extract_full_tree || inspection.detected_boot_files.install_wim.is_some() {
                NetBootOsType::WindowsPeSetup
            } else {
                NetBootOsType::WindowsWimboot
            },
            enabled: true,
            kernel_path: String::new(),
            initrd_path: String::new(),
            kernel_args: String::new(),
            iso_path: iso_virtual_rel.to_string(),
            wimboot_path: "bootloaders/wimboot".to_string(),
            bcd_path: bcd_rel,
            boot_sdi_path: sdi_rel,
            boot_wim_path: wim_rel,
            install_share_path: rel_dir.clone(),
            autounattend_xml: String::new(),
            inject_winpe_script: true,
            custom_script: String::new(),
            san_url: String::new(),
            smb_share: String::new(),
            smb_user: String::new(),
            smb_password: String::new(),
        }
    } else {
        let k_rel = inspection
            .detected_boot_files
            .kernel
            .as_ref()
            .map(|p| format!("{}/{}", rel_dir, p.trim_start_matches('/')))
            .unwrap_or_default();
        let i_rel = inspection
            .detected_boot_files
            .initrd
            .as_ref()
            .map(|p| format!("{}/{}", rel_dir, p.trim_start_matches('/')))
            .unwrap_or_default();

        let kernel_args = match inspection.detected_os.as_str() {
            "ubuntu" => "ip=dhcp boot=casper cloud-config-url=/dev/null url=${iso_url} ---".to_string(),
            "fedora" => format!("ip=dhcp inst.repo=${{base}}/{}", rel_dir),
            "debian" => "ip=dhcp boot=live fetch=${iso_url}".to_string(),
            "alpine" => "modules=loop,squashfs,sd-mod,usb-storage ip=dhcp".to_string(),
            "arch" => format!("ip=dhcp archiso_http_srv=${{base}}/{}/", rel_dir),
            _ => "ip=dhcp".to_string(),
        };

        NetBootEntry {
            id: slug.clone(),
            name: display_name,
            description: format!("Auto-imported Linux ISO ({}, {})", inspection.detected_os, filename),
            os_type: if !k_rel.is_empty() {
                NetBootOsType::LinuxLiveIso
            } else {
                NetBootOsType::SanBoot
            },
            enabled: true,
            kernel_path: k_rel,
            initrd_path: i_rel,
            kernel_args,
            iso_path: iso_virtual_rel.to_string(),
            wimboot_path: String::new(),
            bcd_path: String::new(),
            boot_sdi_path: String::new(),
            boot_wim_path: String::new(),
            install_share_path: String::new(),
            autounattend_xml: String::new(),
            inject_winpe_script: false,
            custom_script: String::new(),
            san_url: format!("${{base}}/{}", iso_virtual_rel.trim_start_matches('/')),
            smb_share: String::new(),
            smb_user: String::new(),
            smb_password: String::new(),
        }
    };

    Ok(IsoImportResult {
        inspection,
        extracted_dir: rel_dir,
        extracted_files,
        extracted_bytes,
        created_entry,
    })
}
