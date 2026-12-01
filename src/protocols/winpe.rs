//! Generator for the `startnet.cmd` that NetBork injects into Windows PE (via wimboot) for Windows
//! Setup profiles.
//!
//! What stock Windows PE offers (verified on the Windows 10 1909 Setup image): SMB, `ftp.exe`,
//! `diskpart`, `reg`, `find`, `wpeutil`, `format`; but no WebDAV client, no iSCSI tools and no HTTP
//! downloader. The script therefore:
//!
//! 1. brings the network up (and switches off WinPE's firewall, which blocks active-mode FTP);
//! 2. gets the install source: an SMB share if the profile has one, otherwise FTP staging, i.e. it
//!    downloads `install.wim` from NetBork's own FTP server onto a staging partition;
//! 3. optionally lays out the disk (the unattended-install form's "wipe disk" mode) with `diskpart`;
//! 4. starts Windows Setup, with the answer file when there is one.
//!
//! Disk safety: anything destructive is gated. A blank disk is used automatically; a disk that has
//! partitions requires the user to type `YES` unless the profile explicitly enables `force_wipe`.

use crate::config::{AppConfig, NetBootEntry, UnattendPartitionMode};
use crate::protocols::netboot::{answer_source, clean_http_rel, AnswerSource};
use crate::protocols::unattend::safe_label;
use std::path::Path;

/// Escapes text for an unquoted `echo` in a .cmd file (metacharacters + `%` expansion).
pub(crate) fn cmd_echo(s: &str) -> String {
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
pub(crate) fn cmd_quoted(s: &str) -> String {
    s.replace('"', "").replace('%', "%%").replace(['\r', '\n'], "")
}

fn is_plain_path(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
}

/// Everything the FTP-staging download needs, validated up front.
struct FtpStaging {
    host: String,
    port: u16,
    remote_path: String,
    file: String,
    bytes: u64,
    mb: u64,
    stage_mb: u64,
}

/// The install image (`install.wim`, else `install.esd`) in the profile's extracted tree:
/// (file name, size in bytes, path on disk).
pub fn install_image(cfg: &AppConfig, entry: &NetBootEntry) -> Option<(String, u64, std::path::PathBuf)> {
    let share_rel = clean_http_rel(&entry.install_share_path);
    if share_rel.is_empty() {
        return None;
    }
    let sources = Path::new(&cfg.http_files.root_dir).join(&share_rel).join("sources");
    ["install.wim", "install.esd"].iter().find_map(|name| {
        let p = sources.join(name);
        std::fs::metadata(&p)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| (name.to_string(), m.len(), p))
    })
}

/// Whether FTP staging can work for this profile right now (`Err` = the reason shown to the user).
pub fn ftp_staging_status(cfg: &AppConfig, entry: &NetBootEntry, base: &str) -> Result<(), String> {
    plan_ftp_staging(cfg, entry, base).map(|_| ())
}

/// Decides whether the boot script can fetch `install.wim` from NetBork's FTP server.
/// `Err` carries a human-readable reason that is shown on the client's screen.
fn plan_ftp_staging(cfg: &AppConfig, entry: &NetBootEntry, base: &str) -> Result<FtpStaging, String> {
    if !cfg.ftp.enabled {
        return Err("NetBork's FTP server is disabled (enable it on the File Servers page)".into());
    }
    if !cfg.ftp.allow_anonymous {
        return Err("anonymous FTP is disabled in NetBork".into());
    }
    let norm = |p: &str| p.replace('\\', "/").trim_end_matches('/').to_string();
    if norm(&cfg.ftp.root_dir) != norm(&cfg.http_files.root_dir) {
        return Err("the FTP root differs from the HTTP/shared-files root".into());
    }
    let share_rel = clean_http_rel(&entry.install_share_path);
    if share_rel.is_empty() {
        return Err("this profile has no extracted install tree (import the ISO with 'Extract entire ISO tree')".into());
    }
    let sources = Path::new(&cfg.http_files.root_dir).join(&share_rel).join("sources");
    let (file, bytes) = ["install.wim", "install.esd"]
        .iter()
        .find_map(|name| {
            std::fs::metadata(sources.join(name))
                .ok()
                .filter(|m| m.is_file())
                .map(|m| (name.to_string(), m.len()))
        })
        .ok_or_else(|| "sources\\install.wim was not found in the extracted tree".to_string())?;
    let remote_path = format!("/{}/sources/{}", share_rel.trim_matches('/'), file);
    if !is_plain_path(&remote_path) {
        return Err("the install path contains characters FTP scripting cannot pass safely".into());
    }
    let host_part = base
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .split('/')
        .next()
        .unwrap_or("");
    let host = match host_part.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host_part,
    };
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')) {
        return Err("the server address is not a plain IPv4 address or host name".into());
    }
    let mb = bytes.div_ceil(1_048_576);
    Ok(FtpStaging {
        host: host.to_string(),
        port: cfg.ftp.port,
        remote_path,
        file,
        bytes,
        mb,
        // NTFS overhead + safety margin on top of the image itself.
        stage_mb: mb + 1024,
    })
}

/// Automatic disk layout requested by the unattended-install form.
struct DiskPlan {
    disk: u32,
    /// Windows partition size in MB; 0 = everything that is left (after the staging partition).
    win_mb: u64,
    label: String,
    efi_mb: u32,
    reserved_mb: u32,
    force: bool,
}

fn disk_plan(entry: &NetBootEntry) -> Option<DiskPlan> {
    let f = &entry.unattend;
    if answer_source_is_form(entry) && f.partition_mode == UnattendPartitionMode::WipeDisk {
        Some(DiskPlan {
            disk: f.target_disk,
            win_mb: f.windows_size_gb as u64 * 1024,
            label: safe_label(&f.windows_label, "Windows"),
            efi_mb: f.efi_size_mb.clamp(100, 2048),
            reserved_mb: f.reserved_size_mb.clamp(100, 2048),
            force: f.force_wipe,
        })
    } else {
        None
    }
}

/// True when the form (not a raw override) is the active answer-file source.
fn answer_source_is_form(entry: &NetBootEntry) -> bool {
    entry.autounattend_xml.trim().is_empty() && entry.unattend.enabled
}

/// Batch section that prepares the disk and falls through to `:@NEXT@`.
///
/// * `plan` = Some: erase the disk and create the full EFI/MSR/Windows (GPT) or System
///   Reserved/Windows (MBR) layout, formatted and lettered.
/// * `plan` = None: staging only (disk 0, a single staging partition), the original behaviour.
/// * `stage_mb` = Some: park a staging partition (label NBSTAGE, letter in %SL%) at the END of the
///   disk, by shrinking the freshly formatted Windows volume when no explicit size was given.
fn disk_block(tag: &str, plan: Option<&DiskPlan>, stage_mb: Option<u64>, next: &str, enable_delayed: bool) -> String {
    let disk = plan.map(|p| p.disk).unwrap_or(0);
    let force = plan.map(|p| p.force).unwrap_or(false);
    let mut s = String::new();
    s.push_str(&format!(":{}disk\n", tag));
    if enable_delayed {
        s.push_str("setlocal enabledelayedexpansion\n");
    }
    s.push_str(&format!("set TD={}\n", disk));
    s.push_str(
        "> X:\\nb_probe.txt echo select disk !TD!\n\
         >> X:\\nb_probe.txt echo list partition\n\
         diskpart /s X:\\nb_probe.txt > X:\\nb_probe.out 2>&1\n\
         find \"Disk !TD! is now the selected disk\" X:\\nb_probe.out >nul\n\
         if errorlevel 1 goto :nodisk\n",
    );
    if force {
        s.push_str("echo.\necho  Disk !TD! will be erased automatically (force wipe is enabled in this profile).\n");
    } else {
        s.push_str(&format!(
            "find \"There are no partitions on this disk\" X:\\nb_probe.out >nul\n\
             if not errorlevel 1 goto :{t}wipe\n\
             echo.\n\
             echo  Disk !TD! already contains partitions:\n\
             type X:\\nb_probe.out\n\
             echo.\n\
             echo  WARNING: ALL DATA ON DISK !TD! WILL BE ERASED to {why}.\n\
             set ANS=\n\
             set /p ANS= Type YES to erase disk !TD! and continue (anything else cancels): \n\
             if /i not \"!ANS!\"==\"YES\" goto :cancel\n",
            t = tag,
            why = if plan.is_some() { "install Windows" } else { "stage and install Windows" }
        ));
    }
    s.push_str(&format!(
        ":{t}wipe\n\
         set WL=\n\
         for %%L in (W V U T Y) do if not defined WL if not exist %%L:\\ set WL=%%L\n\
         set SL=\n\
         for %%L in (S R Q P O) do if not defined SL if not exist %%L:\\ set SL=%%L\n\
         if not defined WL goto :noletter\n\
         if not defined SL goto :noletter\n\
         if \"!PT!\"==\"gpt\" goto :{t}gpt\n\
         goto :{t}mbr\n",
        t = tag
    ));

    // Lines of the diskpart script for one firmware layout.
    let script_lines = |gpt: bool| -> Vec<String> {
        let mut l: Vec<String> = vec!["select disk !TD!".into(), "clean".into()];
        l.push(if gpt { "convert gpt".into() } else { "convert mbr".into() });
        match plan {
            Some(p) => {
                if gpt {
                    l.push(format!("create partition efi size={}", p.efi_mb));
                    l.push("format fs=fat32 quick label=\"System\"".into());
                    l.push("create partition msr size=16".into());
                } else {
                    l.push(format!("create partition primary size={}", p.reserved_mb));
                    l.push("format fs=ntfs quick label=\"System Reserved\"".into());
                    l.push("active".into());
                }
                if p.win_mb > 0 {
                    l.push(format!("create partition primary size={}", p.win_mb));
                } else {
                    l.push("create partition primary".into());
                }
                l.push(format!("format fs=ntfs quick label=\"{}\"", p.label));
                l.push("assign letter=!WL!".into());
                if let Some(st) = stage_mb {
                    if p.win_mb == 0 {
                        // Carve the staging space off the END of the new Windows volume.
                        l.push(format!("shrink desired={}", st));
                    }
                    l.push(format!("create partition primary size={}", st));
                    l.push("format fs=ntfs quick label=NBSTAGE".into());
                    l.push("assign letter=!SL!".into());
                }
            }
            None => {
                let st = stage_mb.unwrap_or(0);
                l.push(format!("create partition primary size={}", st));
                l.push("format fs=ntfs quick label=NBSTAGE".into());
                l.push("assign letter=!SL!".into());
            }
        }
        l
    };
    for (gpt, name) in [(true, "gpt"), (false, "mbr")] {
        s.push_str(&format!(":{}{}\n", tag, name));
        for (i, line) in script_lines(gpt).iter().enumerate() {
            s.push_str(&format!(
                "{} X:\\nb_part.txt echo {}\n",
                if i == 0 { ">" } else { ">>" },
                line
            ));
        }
        s.push_str(&format!("goto :{}run\n", tag));
    }
    s.push_str(&format!(
        ":{t}run\n\
         echo Creating the disk layout (!PT!) ...\n\
         diskpart /s X:\\nb_part.txt > X:\\nb_part.out 2>&1\n",
        t = tag
    ));
    if plan.is_some() {
        s.push_str("if not exist !WL!:\\ goto :partfail\n");
    }
    if stage_mb.is_some() {
        s.push_str("if not exist !SL!:\\ goto :partfail\n");
    }
    s.push_str(&format!(
        "echo.\n\
         echo Disk layout:\n\
         > X:\\nb_show.txt echo select disk !TD!\n\
         >> X:\\nb_show.txt echo list partition\n\
         diskpart /s X:\\nb_show.txt | find \"Partition\"\n\
         goto :{}\n",
        next
    ));
    s
}

/// Batch section: download `install.wim` over FTP onto `!SL!:` and start Setup from it.
fn ftp_download_block(p: &FtpStaging, unattend: &str) -> String {
    let template = r##":ftpdl
> X:\nb_ftp.txt echo open @HOST@ @PORT@
>> X:\nb_ftp.txt echo user anonymous netbork@pxe.local
>> X:\nb_ftp.txt echo binary
>> X:\nb_ftp.txt echo lcd !SL!:\
>> X:\nb_ftp.txt echo get @RPATH@ @FILE@
>> X:\nb_ftp.txt echo quit
del X:\nb_ftp.done 2>nul
echo Downloading @FILE@ (@MB@ MB) from NetBork - this takes a few minutes ...
start "NetBork FTP download" /min cmd /c "ftp -n -s:X:\nb_ftp.txt > X:\nb_ftp.log 2>&1 & echo done > X:\nb_ftp.done"
rem Progress comes from the staging drive free space: directory-entry file sizes are unreliable
rem while another process is still writing the file.
rem `dir` of a completely empty drive prints "File Not Found" and no "bytes free" line, so park a
rem marker file there first; the free-space baseline is measured with it in place.
> !SL!:\nb_marker.tmp echo staging
call :freemb !SL! FREE0
set LASTSZ=-1
set LASTFREE=-1
set STALL=0
:ftpwait
if exist X:\nb_ftp.done goto :ftpdone
set CUR=
for %%I in (!SL!:\@FILE@) do set CUR=%%~zI
if not defined CUR set CUR=0
call :freemb !SL! FREE1
set /a USED=FREE0-FREE1
if !USED! LSS 0 set USED=0
set /a USEDMB=USED*954/1000
set CHANGED=1
if "!CUR!"=="!LASTSZ!" if "!FREE1!"=="!LASTFREE!" set CHANGED=0
if "!CHANGED!"=="1" (set STALL=0) else (set /a STALL+=1)
set LASTSZ=!CUR!
set LASTFREE=!FREE1!
if !STALL! GEQ 30 goto :ftpstall
echo   downloaded about !USEDMB! of @MB@ MB
ping -n 6 127.0.0.1 >nul
goto :ftpwait
:ftpdone
dir /-c !SL!:\@FILE@ 2>nul | find "@BYTES@" >nul
if errorlevel 1 goto :ftpfail
del !SL!:\nb_marker.tmp 2>nul
echo Download complete. Starting Windows Setup ...
if exist X:\setup.exe (
    X:\setup.exe /installfrom:!SL!:\@FILE@@UNATTEND@
    goto :setupkeep
)
X:\sources\setup.exe /installfrom:!SL!:\@FILE@@UNATTEND@
goto :setupkeep
:ftpstall
echo.
echo [ERROR] The download stalled: no data for about 3 minutes. FTP log:
type X:\nb_ftp.log
echo If the log shows 425 or Data connection failed, a firewall is blocking active FTP between this PC and NetBork.
goto :shell
:ftpfail
echo.
echo [ERROR] The download failed or is incomplete (expected @BYTES@ bytes). Staged files:
dir !SL!:\
echo FTP log:
type X:\nb_ftp.log
goto :shell
:freemb
set "_F="
for /f "tokens=3" %%A in ('dir /-c %1:\ ^| find "bytes free"') do set "_F=%%A"
if not defined _F set "_F=0"
set "_M=!_F:~0,-6!"
if not defined _M set "_M=0"
set "%2=!_M!"
goto :eof
"##;
    template
        .replace("@HOST@", &p.host)
        .replace("@PORT@", &p.port.to_string())
        .replace("@RPATH@", &p.remote_path)
        .replace("@FILE@", &p.file)
        .replace("@BYTES@", &p.bytes.to_string())
        .replace("@MB@", &p.mb.to_string())
        .replace("@UNATTEND@", unattend)
}

/// Shared error/exit labels used by every flow.
const COMMON_LABELS: &str = r##":setupkeep
rem setup.exe is only a launcher: it can return while the real Setup keeps working. If this script
rem simply ended here, winpeshl would exit and Windows PE would reboot in the middle of the image
rem apply (verified in QEMU: boot files never written, "An operating system wasn't found").
rem Stay alive instead; Setup restarts the machine itself when it is done.
echo.
echo Windows Setup is running. This window is the Windows PE command prompt behind it.
cmd.exe
goto :eof
:nodisk
echo.
echo [ERROR] Windows PE sees no disk !TD!. The machine may use a storage controller Windows PE has no driver for.
goto :shell
:noletter
echo [ERROR] No free drive letters for the new partitions.
goto :shell
:partfail
echo.
echo [ERROR] Could not create the disk layout. diskpart said:
type X:\nb_part.out
goto :shell
:cancel
echo Cancelled. The disk was not changed.
goto :shell
"##;

/// Builds the complete `startnet.cmd` (CRLF line endings) for a Windows Setup profile.
pub fn startnet_cmd(cfg: &AppConfig, entry: &NetBootEntry, base: &str) -> String {
    let share_rel = clean_http_rel(&entry.install_share_path);
    let source = answer_source(cfg, entry);
    // Form-generated answer files exist once per firmware layout; the partition number differs.
    let unattend_flag = match source {
        Some(AnswerSource::Form) => " /unattend:X:\\Windows\\System32\\autounattend-%PT%.xml",
        Some(_) => " /unattend:X:\\Windows\\System32\\autounattend.xml",
        None => "",
    };
    let plan = disk_plan(entry);

    // SMB: tried first when the profile configures a share.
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
            "echo Mapping SMB installation source {} to Z: ...\n\
             net use Z: \"{}\"{} /persistent:no\n\
             dir Z:\\ >nul 2>&1\n\
             if not errorlevel 1 goto :mapped\n\
             echo [WARN] SMB mapping failed.\n",
            cmd_echo(&smb),
            cmd_quoted(&smb),
            creds
        )
    };
    let share_hint = if share_rel.is_empty() {
        "the extracted ISO root".to_string()
    } else {
        format!("[NetBork shared files]\\{}", share_rel.replace('/', "\\"))
    };

    let ftp = plan_ftp_staging(cfg, entry, base);
    let (after_smb, ftp_reason) = match &ftp {
        Ok(_) => ("goto :ftpstage".to_string(), String::new()),
        Err(reason) => (
            "goto :nosource".to_string(),
            format!("echo        FTP staging is unavailable: {}\n", cmd_echo(reason)),
        ),
    };

    // After the SMB share is mapped: optional automatic disk layout, then Setup from Z:.
    let (mapped_prep, smb_disk) = match &plan {
        Some(p) => ("goto :smbdisk\n".to_string(), disk_block("smb", Some(p), None, "smblaunch", true)),
        None => (String::new(), String::new()),
    };

    let ftp_block = match &ftp {
        Ok(f) => {
            let mut b = String::new();
            b.push_str(&format!(
                ":ftpstage\nsetlocal enabledelayedexpansion\necho.\n\
                 echo ------------------------------------------------------------\n\
                 echo  No SMB share is configured: using NetBork FTP staging.\n\
                 echo  Source  : ftp://{}:{}{}  ({} MB)\n\
                 echo  Staging : a {} MB NTFS partition on disk {}\n\
                 echo ------------------------------------------------------------\n\
                 set TRY=0\n\
                 :netwait\n\
                 ping -n 1 -w 1000 {} >nul\n\
                 if not errorlevel 1 goto :netok\n\
                 set /a TRY+=1\n\
                 if !TRY! GEQ 25 goto :netok\n\
                 ping -n 2 127.0.0.1 >nul\n\
                 goto :netwait\n\
                 :netok\n",
                f.host,
                f.port,
                f.remote_path,
                f.mb,
                f.stage_mb,
                plan.as_ref().map(|p| p.disk).unwrap_or(0),
                f.host
            ));
            b.push_str(&disk_block("ftp", plan.as_ref(), Some(f.stage_mb), "ftpdl", false));
            b.push_str(&ftp_download_block(f, unattend_flag));
            b
        }
        Err(_) => String::new(),
    };

    let template = r#"@echo off
echo ============================================================
echo   NetBork Windows Network Setup Bootstrapper
echo   Profile: @NAME@
echo ============================================================
echo Initializing WinPE network stack...
wpeinit
wpeutil DisableFirewall >nul 2>&1
set PT=mbr
reg query HKLM\System\CurrentControlSet\Control /v PEFirmwareType 2>nul | find "0x2" >nul
if not errorlevel 1 set PT=gpt
ping -n 4 127.0.0.1 >nul
@SMB@@AFTERSMB@
:mapped
@MAPPEDPREP@:smblaunch
if exist Z:\setup.exe (
    echo Launching Windows Setup from Z:\setup.exe ...
    Z:\setup.exe@UNATTEND@
    goto :setupkeep
)
if exist Z:\sources\setup.exe (
    echo Launching Windows Setup from Z:\sources\setup.exe ...
    Z:\sources\setup.exe@UNATTEND@
    goto :setupkeep
)
echo [WARN] Z: is mapped but has no setup.exe - point the share at the extracted ISO root.
goto :shell
:nosource
echo.
echo [INFO] No Windows installation source could be reached.
echo        Windows PE cannot open HTTP/WebDAV shares and has no HTTP client.
@REASON@echo        Easiest fix: share the extracted ISO folder over SMB: @HINT@
echo        then set the SMB install share on this NetBork profile, or map it by hand:
echo            net use Z: \\SERVER\SHARE   then   Z:\setup.exe
goto :shell
@SMBDISK@@FTPBLOCK@@COMMON@:shell
echo Dropping to interactive WinPE command prompt...
cmd.exe
"#;
    let script = template
        .replace("@NAME@", &cmd_echo(&entry.name))
        .replace("@SMB@", &smb_block)
        .replace("@AFTERSMB@", &after_smb)
        .replace("@MAPPEDPREP@", &mapped_prep)
        .replace("@UNATTEND@", unattend_flag)
        .replace("@REASON@", &ftp_reason)
        .replace("@HINT@", &cmd_echo(&share_hint))
        .replace("@SMBDISK@", &smb_disk)
        .replace("@FTPBLOCK@", &ftp_block)
        .replace("@COMMON@", COMMON_LABELS);
    // WinPE batch files need CRLF line endings.
    script.replace("\r\n", "\n").replace('\n', "\r\n")
}
