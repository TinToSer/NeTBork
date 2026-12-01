//! Answer-file (`autounattend.xml`) generation from NetBork's "unattended install" form, plus a
//! tiny WIM header reader that lists the editions inside `install.wim` for the form's dropdown.
//!
//! Partitioning note: the answer file never contains a `DiskConfiguration`. When the form asks for
//! an automatic disk layout, the generated `startnet.cmd` creates it with `diskpart` *before* Setup
//! starts (it has to: during an FTP-staged install `install.wim` lives on the same disk, and a
//! wipe done by Setup would delete the image it is installing from). The answer file then only says
//! which partition to install into, which is why there is one file per firmware layout.

use crate::config::{UnattendForm, UnattendPartitionMode};
use anyhow::{anyhow, Result};
use serde::Serialize;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Disk layout the boot script creates; decides the number of the Windows partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// UEFI: 1 = EFI system, 2 = MSR, 3 = Windows.
    Gpt,
    /// Legacy BIOS: 1 = System Reserved, 2 = Windows.
    Mbr,
}

impl Layout {
    pub fn tag(self) -> &'static str {
        match self {
            Layout::Gpt => "gpt",
            Layout::Mbr => "mbr",
        }
    }

    pub fn from_tag(s: &str) -> Option<Layout> {
        match s.to_ascii_lowercase().as_str() {
            "gpt" => Some(Layout::Gpt),
            "mbr" => Some(Layout::Mbr),
            _ => None,
        }
    }

    pub fn windows_partition_id(self) -> u32 {
        match self {
            Layout::Gpt => 3,
            Layout::Mbr => 2,
        }
    }
}

pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 forbids most control characters.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// A volume label that is safe inside `diskpart` scripts and batch files.
pub fn safe_label(s: &str, fallback: &str) -> String {
    let cleaned: String = s
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-'))
        .take(32)
        .collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn plain(s: &str, allowed_extra: &str, fallback: &str) -> String {
    let t: String = s
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || allowed_extra.contains(*c))
        .collect();
    if t.is_empty() {
        fallback.to_string()
    } else {
        t
    }
}

fn valid_product_key(k: &str) -> bool {
    let parts: Vec<&str> = k.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .all(|p| p.len() == 5 && p.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Windows account names: no control characters or  " / \ [ ] : ; | = , + * ? < >  and at most 20 chars.
fn safe_username(s: &str) -> String {
    let t: String = s
        .trim()
        .chars()
        .filter(|c| !c.is_control() && !"\"/\\[]:;|=,+*?<>@".contains(*c))
        .take(20)
        .collect();
    let t = t.trim().trim_end_matches('.').to_string();
    if t.is_empty() {
        "admin".to_string()
    } else {
        t
    }
}

fn safe_computer_name(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() || t == "*" {
        return "*".to_string();
    }
    let cleaned: String = t
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(15)
        .collect();
    if cleaned.is_empty() {
        "*".to_string()
    } else {
        cleaned
    }
}

/// Result of building an answer file: the XML plus human-readable notes about anything adjusted.
pub struct AnswerFile {
    pub xml: String,
    pub warnings: Vec<String>,
}

/// Windows keeps every first-logon command in a RunOnce value, and Run/RunOnce values longer than
/// 259 characters are silently skipped (verified on Windows 10 1909: 200 and 250 characters run, 270
/// and 340 never do, with nothing in any log). Every generated command must stay below this.
pub const MAX_LOGON_COMMAND_CHARS: usize = 259;

/// Command run at first logon: delete the NBSTAGE staging partition (last on the disk, right after
/// C:) and give the space back to C:. A no-op when no staging partition exists. Verified in a real
/// install: the script shrinks 5 GB NBSTAGE away and C: grows to the whole disk. Keep it short (see
/// [`MAX_LOGON_COMMAND_CHARS`]).
const CLEANUP_STAGING_CMD: &str = "powershell -nop -ep bypass -c \"$v=Get-Volume -FileSystemLabel NBSTAGE;\
if($v){$v|Get-Partition|Remove-Partition -Confirm:$false;\
Resize-Partition -DriveLetter C -Size (Get-PartitionSupportedSize -DriveLetter C).SizeMax}\"";

pub fn build_answer_file(form: &UnattendForm, layout: Layout) -> AnswerFile {
    let mut warnings = Vec::new();
    let mut x = String::with_capacity(6 * 1024);

    let ui = plain(&form.ui_language, "-_:", "en-US");
    let input = plain(&form.input_locale, "-_:", &ui);
    let system = plain(&form.system_locale, "-_:", &ui);
    let user = plain(&form.user_locale, "-_:", &ui);
    let tz = {
        let t: String = form
            .time_zone
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || " .,()_+-".contains(*c))
            .collect();
        if t.is_empty() {
            "UTC".to_string()
        } else {
            t
        }
    };

    let comp = |name: &str| {
        format!(
            "<component name=\"{}\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" \
             language=\"neutral\" versionScope=\"nonSxS\" \
             xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" \
             xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n",
            name
        )
    };
    let locale_block = |ind: &str| {
        format!(
            "{i}<InputLocale>{}</InputLocale>\n{i}<SystemLocale>{}</SystemLocale>\n\
             {i}<UILanguage>{}</UILanguage>\n{i}<UserLocale>{}</UserLocale>\n",
            xml_escape(&input),
            xml_escape(&system),
            xml_escape(&ui),
            xml_escape(&user),
            i = ind
        )
    };

    x.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    x.push_str("<!-- Generated by NetBork from the unattended-install form. -->\n");
    x.push_str("<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">\n");

    // ---------------------------------------------------------------- windowsPE
    x.push_str("  <settings pass=\"windowsPE\">\n    ");
    x.push_str(&comp("Microsoft-Windows-International-Core-WinPE"));
    x.push_str(&format!(
        "      <SetupUILanguage>\n        <UILanguage>{}</UILanguage>\n      </SetupUILanguage>\n",
        xml_escape(&ui)
    ));
    x.push_str(&locale_block("      "));
    x.push_str("    </component>\n    ");
    x.push_str(&comp("Microsoft-Windows-Setup"));

    x.push_str("      <UserData>\n");
    // Real Windows Setup (verified on Windows 10 1909 media) refuses an answer file whose <UserData>
    // has no <ProductKey>/<Key> ("Windows cannot read the <ProductKey> setting"), and an element
    // with only <WillShowUI> is rejected the same way. An *empty* <Key/> with WillShowUI=OnError is
    // accepted: Setup carries on without a key and activates later.
    let mut key = form.product_key.trim().to_ascii_uppercase();
    if !key.is_empty() && !valid_product_key(&key) {
        warnings.push(format!(
            "Product key '{}' is not in the XXXXX-XXXXX-XXXXX-XXXXX-XXXXX format and was left out.",
            form.product_key.trim()
        ));
        key.clear();
    }
    x.push_str(&format!(
        "        <ProductKey>\n          <Key>{}</Key>\n          <WillShowUI>OnError</WillShowUI>\n        </ProductKey>\n",
        xml_escape(&key)
    ));
    x.push_str("        <AcceptEula>true</AcceptEula>\n");
    if !form.owner.trim().is_empty() {
        x.push_str(&format!("        <FullName>{}</FullName>\n", xml_escape(form.owner.trim())));
    }
    if !form.organization.trim().is_empty() {
        x.push_str(&format!(
            "        <Organization>{}</Organization>\n",
            xml_escape(form.organization.trim())
        ));
    }
    x.push_str("      </UserData>\n");

    let image_selector = if !form.image_name.trim().is_empty() {
        Some(("/IMAGE/NAME", form.image_name.trim().to_string()))
    } else if form.image_index > 0 {
        Some(("/IMAGE/INDEX", form.image_index.to_string()))
    } else {
        None
    };
    let wipe = form.partition_mode == UnattendPartitionMode::WipeDisk;
    if image_selector.is_some() || wipe {
        x.push_str("      <ImageInstall>\n        <OSImage>\n");
        if let Some((k, v)) = &image_selector {
            x.push_str(&format!(
                "          <InstallFrom>\n            <MetaData wcm:action=\"add\">\n              <Key>{}</Key>\n              \
                 <Value>{}</Value>\n            </MetaData>\n          </InstallFrom>\n",
                k,
                xml_escape(v)
            ));
        }
        if wipe {
            x.push_str(&format!(
                "          <InstallTo>\n            <DiskID>{}</DiskID>\n            <PartitionID>{}</PartitionID>\n          </InstallTo>\n",
                form.target_disk,
                layout.windows_partition_id()
            ));
        }
        x.push_str("          <WillShowUI>OnError</WillShowUI>\n");
        x.push_str("        </OSImage>\n      </ImageInstall>\n");
    }
    x.push_str("    </component>\n  </settings>\n");

    // ---------------------------------------------------------------- specialize
    x.push_str("  <settings pass=\"specialize\">\n    ");
    x.push_str(&comp("Microsoft-Windows-Shell-Setup"));
    x.push_str(&format!(
        "      <ComputerName>{}</ComputerName>\n      <TimeZone>{}</TimeZone>\n",
        xml_escape(&safe_computer_name(&form.computer_name)),
        xml_escape(&tz)
    ));
    if !form.owner.trim().is_empty() {
        x.push_str(&format!(
            "      <RegisteredOwner>{}</RegisteredOwner>\n",
            xml_escape(form.owner.trim())
        ));
    }
    if !form.organization.trim().is_empty() {
        x.push_str(&format!(
            "      <RegisteredOrganization>{}</RegisteredOrganization>\n",
            xml_escape(form.organization.trim())
        ));
    }
    x.push_str("    </component>\n  </settings>\n");

    // ---------------------------------------------------------------- oobeSystem
    x.push_str("  <settings pass=\"oobeSystem\">\n    ");
    x.push_str(&comp("Microsoft-Windows-International-Core"));
    x.push_str(&locale_block("      "));
    x.push_str("    </component>\n    ");
    x.push_str(&comp("Microsoft-Windows-Shell-Setup"));

    if form.skip_oobe {
        let net = match form.network_location.trim() {
            "Work" => "Work",
            "Other" => "Other",
            _ => "Home",
        };
        x.push_str(&format!(
            "      <OOBE>\n        <HideEULAPage>true</HideEULAPage>\n        \
             <HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>\n        \
             <HideOnlineAccountScreens>true</HideOnlineAccountScreens>\n        \
             <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>\n        \
             <HideLocalAccountScreen>true</HideLocalAccountScreen>\n        \
             <NetworkLocation>{}</NetworkLocation>\n        <ProtectYourPC>3</ProtectYourPC>\n        \
             <SkipMachineOOBE>true</SkipMachineOOBE>\n        <SkipUserOOBE>true</SkipUserOOBE>\n      </OOBE>\n",
            net
        ));
    }

    let username = safe_username(&form.username);
    if username != form.username.trim() && !form.username.trim().is_empty() {
        warnings.push(format!("Account name was adjusted to '{}'.", username));
    }
    let password = xml_escape(&form.password);
    let group = if form.administrator { "Administrators" } else { "Users" };
    x.push_str(&format!(
        "      <UserAccounts>\n        <LocalAccounts>\n          <LocalAccount wcm:action=\"add\">\n            \
         <Name>{u}</Name>\n            <Password>\n              <Value>{p}</Value>\n              \
         <PlainText>true</PlainText>\n            </Password>\n            <Group>{g}</Group>\n          \
         </LocalAccount>\n        </LocalAccounts>\n      </UserAccounts>\n",
        u = xml_escape(&username),
        p = password,
        g = group
    ));
    if form.autologon {
        x.push_str(&format!(
            "      <AutoLogon>\n        <Enabled>true</Enabled>\n        <Username>{u}</Username>\n        \
             <Password>\n          <Value>{p}</Value>\n          <PlainText>true</PlainText>\n        </Password>\n        \
             <LogonCount>{c}</LogonCount>\n      </AutoLogon>\n",
            u = xml_escape(&username),
            p = password,
            c = form.autologon_count.max(1)
        ));
    }

    // First-logon commands (run in order, synchronously).
    let mut cmds: Vec<(String, String)> = Vec::new();
    if form.enable_rdp {
        cmds.push((
            "Enable Remote Desktop".into(),
            "cmd /c reg add \"HKLM\\SYSTEM\\CurrentControlSet\\Control\\Terminal Server\" /v fDenyTSConnections /t REG_DWORD /d 0 /f".into(),
        ));
        cmds.push((
            "Allow Remote Desktop through the firewall".into(),
            "cmd /c netsh advfirewall firewall set rule group=\"remote desktop\" new enable=Yes".into(),
        ));
    }
    if wipe && form.remove_staging_after_install {
        if form.autologon || form.administrator {
            cmds.push((
                "Remove NetBork staging partition and grow C:".into(),
                CLEANUP_STAGING_CMD.to_string(),
            ));
        } else {
            warnings.push(
                "Staging-partition cleanup needs an administrator account that logs on; it was skipped."
                    .into(),
            );
        }
    }
    for (n, c) in form
        .first_logon_commands
        .iter()
        .map(|c| c.trim())
        .filter(|c| !c.is_empty())
        .enumerate()
    {
        let len = c.chars().count();
        if len > MAX_LOGON_COMMAND_CHARS {
            warnings.push(format!(
                "First-logon command {} is {} characters long. Windows silently skips first-logon commands over {} characters; shorten it or run a script file instead.",
                n + 1,
                len,
                MAX_LOGON_COMMAND_CHARS
            ));
        }
        cmds.push(("Custom command".to_string(), c.to_string()));
    }
    if !cmds.is_empty() {
        x.push_str("      <FirstLogonCommands>\n");
        for (i, (desc, cmd)) in cmds.iter().enumerate() {
            x.push_str(&format!(
                "        <SynchronousCommand wcm:action=\"add\">\n          <Order>{}</Order>\n          \
                 <CommandLine>{}</CommandLine>\n          <Description>{}</Description>\n        </SynchronousCommand>\n",
                i + 1,
                xml_escape(cmd),
                xml_escape(desc)
            ));
        }
        x.push_str("      </FirstLogonCommands>\n");
    }
    x.push_str("    </component>\n  </settings>\n");
    x.push_str("</unattend>\n");

    AnswerFile { xml: x, warnings }
}

// ============================================================================
// WIM header reader (editions list)
// ============================================================================

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WimImage {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub edition_id: String,
    pub total_bytes: u64,
}

fn tag_text(block: &str, tag: &str) -> String {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    match block.find(&open) {
        Some(s) => {
            let rest = &block[s + open.len()..];
            let end = rest.find(&close).unwrap_or(rest.len());
            rest[..end]
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&amp;", "&")
                .trim()
                .to_string()
        }
        None => String::new(),
    }
}

/// Parses the `<WIM>` XML metadata text into its images.
pub fn parse_wim_xml(xml: &str) -> Vec<WimImage> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<IMAGE INDEX=\"") {
        let after = &rest[pos + "<IMAGE INDEX=\"".len()..];
        let idx_end = after.find('"').unwrap_or(0);
        let index: u32 = after[..idx_end].parse().unwrap_or(0);
        let block_end = after.find("</IMAGE>").unwrap_or(after.len());
        let block = &after[..block_end];
        out.push(WimImage {
            index,
            name: tag_text(block, "NAME"),
            description: tag_text(block, "DESCRIPTION"),
            edition_id: tag_text(block, "EDITIONID"),
            total_bytes: tag_text(block, "TOTALBYTES").parse().unwrap_or(0),
        });
        rest = &after[block_end..];
    }
    out
}

/// Lists the images of a `.wim`/`.esd` by reading only its header and the (uncompressed) XML
/// metadata resource; the multi-gigabyte image data is never touched.
pub fn read_wim_images(path: &Path) -> Result<Vec<WimImage>> {
    let mut f = std::fs::File::open(path)?;
    let mut h = [0u8; 208];
    f.read_exact(&mut h)?;
    if &h[0..8] != b"MSWIM\0\0\0" {
        return Err(anyhow!("not a WIM file"));
    }
    // RESHDR_DISK_SHORT of the XML data at offset 72: size+flags (u64), offset (u64), original size (u64).
    let size_flags = u64::from_le_bytes(h[72..80].try_into().unwrap());
    let flags = (size_flags >> 56) as u8;
    let size = size_flags & 0x00FF_FFFF_FFFF_FFFF;
    let offset = u64::from_le_bytes(h[80..88].try_into().unwrap());
    if flags & 0x04 != 0 {
        return Err(anyhow!("compressed WIM metadata is not supported"));
    }
    if size == 0 || size > 32 * 1024 * 1024 {
        return Err(anyhow!("implausible WIM metadata size {}", size));
    }
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; size as usize];
    f.read_exact(&mut buf)?;
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&units);
    let text = text.trim_start_matches('\u{feff}');
    Ok(parse_wim_xml(text))
}
