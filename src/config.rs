use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub general: GeneralConfig,
    pub web_ui: WebUiConfig,
    pub http_files: HttpFilesConfig,
    pub ftp: FtpConfig,
    pub tftp: TftpConfig,
    pub dns: DnsConfig,
    pub dhcp: DhcpConfig,
    pub netboot: NetBootConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub server_name: String,
    pub bind_ip: String,
    pub advertise_ip: String,
    pub data_dir: String,
    pub root_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebUiConfig {
    pub bind_ip: String,
    pub port: u16,
    pub tls_enabled: bool,
    pub tls_cert_path: Option<String>,
    pub tls_key_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HttpFilesConfig {
    pub enabled: bool,
    pub bind_ip: String,
    pub port: u16,
    pub tls_enabled: bool,
    pub tls_port: u16,
    pub root_dir: String,
    pub read_only: bool,
    pub enable_webdav: bool,
    pub enable_directory_listing: bool,
    pub max_upload_mb: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FtpConfig {
    pub enabled: bool,
    pub bind_ip: String,
    pub port: u16,
    pub root_dir: String,
    pub read_only: bool,
    pub allow_anonymous: bool,
    pub pasv_port_start: u16,
    pub pasv_port_end: u16,
    pub pasv_advertise_ip: String,
    pub users: Vec<FtpUser>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FtpUser {
    pub username: String,
    pub password: String,
    pub read_only: bool,
    pub home_subdir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TftpConfig {
    pub enabled: bool,
    pub bind_ip: String,
    pub port: u16,
    pub root_dir: String,
    pub allow_write: bool,
    pub max_blksize: u16,
    pub max_windowsize: u16,
    pub timeout_secs: u8,
    pub max_retries: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DnsConfig {
    pub enabled: bool,
    pub bind_ip: String,
    pub port: u16,
    pub enable_tcp: bool,
    pub local_domain: String,
    pub register_dhcp_leases: bool,
    pub upstreams: Vec<String>,
    pub cache_enabled: bool,
    pub cache_max_entries: usize,
    pub records: Vec<DnsRecordConfig>,
    pub blocklist: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DnsRecordConfig {
    pub id: String,
    pub name: String,
    pub record_type: String, // A, AAAA, CNAME, TXT, MX, PTR, NS, SRV
    pub value: String,
    pub ttl: u32,
    #[serde(default)]
    pub priority: Option<u16>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DhcpMode {
    Full,
    ProxyOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DhcpConfig {
    pub enabled: bool,
    pub mode: DhcpMode,
    pub bind_ip: String,
    pub server_ip: String,
    pub subnet_mask: String,
    pub pool_start: String,
    pub pool_end: String,
    pub router: String,
    pub dns_servers: Vec<String>,
    pub domain_name: String,
    pub lease_time_secs: u32,
    pub pxe_enabled: bool,
    pub proxy_port: u16,
    pub reservations: Vec<DhcpReservation>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DhcpReservation {
    pub mac: String,
    pub ip: String,
    pub hostname: String,
    #[serde(default)]
    pub boot_entry_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum NetBootMode {
    /// NetBoot Studio (iPXE): chains PXE ROM -> iPXE -> dynamic HTTP menu (`/netboot/boot.ipxe`).
    #[default]
    IpxeStudio,
    /// Classic PXE / Custom TFTP: advertises custom per-arch bootfiles (e.g. `lpxelinux.0`,
    /// `pxelinux.0`, `syslinux.efi`, `grubx64.efi`) directly over TFTP, bypassing iPXE menu hijack.
    ClassicTftp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetBootConfig {
    pub enabled: bool,
    pub mode: NetBootMode,
    pub menu_title: String,
    pub menu_timeout_ms: u32,
    pub default_entry_id: Option<String>,
    pub http_base_url: String, // auto-computed from advertise_ip + http_files.port when empty
    pub bios_bootfile: String,
    pub uefi_x64_bootfile: String,
    pub uefi_ia32_bootfile: String,
    pub uefi_arm64_bootfile: String,
    pub uefi_http_boot_enabled: bool,
    // Classic TFTP / Custom PXE settings (used when `mode == NetBootMode::ClassicTftp`)
    pub classic_bios_bootfile: String,
    pub classic_uefi_x64_bootfile: String,
    pub classic_uefi_ia32_bootfile: String,
    pub classic_uefi_arm64_bootfile: String,
    /// Optional RFC 5071 DHCP Option 209 (`pxelinux.configfile`). Empty = omit (default search).
    pub classic_pxelinux_configfile: String,
    /// Optional RFC 5071 DHCP Option 210 (`pxelinux.pathprefix`). Supports `${server_ip}` & `${http_base}`.
    pub classic_pxelinux_pathprefix: String,
    /// Optional RFC 5071 DHCP Option 211 (`pxelinux.reboottime`, seconds).
    pub classic_pxelinux_reboottime: Option<u32>,
    pub entries: Vec<NetBootEntry>,
    pub mac_bindings: Vec<MacBootBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NetBootOsType {
    LinuxKernel,
    LinuxLiveIso,
    WindowsWimboot,
    WindowsPeSetup,
    TftpChainload,
    CustomIpxe,
    SanBoot,
    LocalDisk,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetBootEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub os_type: NetBootOsType,
    #[serde(default = "default_true")]
    pub enabled: bool,
    // Linux fields
    #[serde(default)]
    pub kernel_path: String,
    #[serde(default)]
    pub initrd_path: String,
    #[serde(default)]
    pub kernel_args: String,
    #[serde(default)]
    pub iso_path: String,
    // Windows wimboot / WinPE fields
    #[serde(default)]
    pub wimboot_path: String,
    #[serde(default)]
    pub bcd_path: String,
    #[serde(default)]
    pub boot_sdi_path: String,
    #[serde(default)]
    pub boot_wim_path: String,
    #[serde(default)]
    pub install_share_path: String,
    #[serde(default)]
    pub autounattend_xml: String,
    #[serde(default)]
    pub inject_winpe_script: bool,
    // Custom iPXE / SAN
    #[serde(default)]
    pub custom_script: String,
    #[serde(default)]
    pub san_url: String,
    // Classic TFTP / PXELINUX chainload fields (BIOS & optional UEFI bootfiles + RFC 5071 opts)
    #[serde(default)]
    pub tftp_bootfile: String,
    #[serde(default)]
    pub tftp_uefi_bootfile: String,
    #[serde(default)]
    pub pxelinux_configfile: String,
    #[serde(default)]
    pub pxelinux_pathprefix: String,
    // Windows Setup install source over SMB (stock WinPE cannot mount HTTP/WebDAV shares)
    #[serde(default)]
    pub smb_share: String,
    #[serde(default)]
    pub smb_user: String,
    #[serde(default)]
    pub smb_password: String,
    /// Unattended-install wizard (generated answer file + disk layout) for Windows Setup profiles.
    #[serde(default)]
    pub unattend: UnattendForm,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum UnattendPartitionMode {
    /// Setup shows its normal disk page.
    #[default]
    Interactive,
    /// NetBork erases the target disk and creates the layout itself (diskpart), then Setup installs
    /// into the Windows partition without asking.
    WipeDisk,
}

/// Everything the "unattended install" form can set. Every field has a safe default so older
/// configuration files keep loading. When `enabled`, NetBork generates the answer file (one per
/// firmware type, because the Windows partition number differs between GPT and MBR layouts).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct UnattendForm {
    pub enabled: bool,
    // Regional
    pub ui_language: String,
    pub input_locale: String,
    pub system_locale: String,
    pub user_locale: String,
    pub time_zone: String,
    // Edition & licensing
    pub image_name: String,
    pub image_index: u32,
    pub product_key: String,
    // Machine
    pub computer_name: String,
    pub owner: String,
    pub organization: String,
    // First account & first run
    pub username: String,
    pub password: String,
    pub administrator: bool,
    pub autologon: bool,
    pub autologon_count: u32,
    pub skip_oobe: bool,
    pub network_location: String,
    pub enable_rdp: bool,
    pub first_logon_commands: Vec<String>,
    // Disk
    pub partition_mode: UnattendPartitionMode,
    pub target_disk: u32,
    /// Windows partition size in GB; 0 = all remaining space.
    pub windows_size_gb: u32,
    pub windows_label: String,
    pub efi_size_mb: u32,
    pub reserved_size_mb: u32,
    /// Skip the "type YES" confirmation even when the disk already has partitions.
    pub force_wipe: bool,
    /// Delete the temporary staging partition and grow C: back at first logon.
    pub remove_staging_after_install: bool,
}

impl Default for UnattendForm {
    fn default() -> Self {
        Self {
            enabled: false,
            ui_language: "en-US".into(),
            input_locale: "en-US".into(),
            system_locale: "en-US".into(),
            user_locale: "en-US".into(),
            time_zone: "UTC".into(),
            image_name: String::new(),
            image_index: 0,
            product_key: String::new(),
            computer_name: "*".into(),
            owner: String::new(),
            organization: String::new(),
            username: "admin".into(),
            password: String::new(),
            administrator: true,
            autologon: true,
            autologon_count: 1,
            skip_oobe: true,
            network_location: "Home".into(),
            enable_rdp: false,
            first_logon_commands: Vec::new(),
            partition_mode: UnattendPartitionMode::Interactive,
            target_disk: 0,
            windows_size_gb: 0,
            windows_label: "Windows".into(),
            efi_size_mb: 260,
            reserved_size_mb: 500,
            force_wipe: false,
            remove_staging_after_install: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MacBootBinding {
    pub mac: String,
    pub entry_id: String,
    pub label: String,
}

fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self::default_with_ip(crate::net_utils::detect_primary_ipv4().unwrap_or(Ipv4Addr::new(192, 168, 1, 10)))
    }
}

impl AppConfig {
    pub fn default_with_ip(primary_ip: Ipv4Addr) -> Self {
        let ip_str = primary_ip.to_string();
        let octets = primary_ip.octets();
        let pool_start = format!("{}.{}.{}.100", octets[0], octets[1], octets[2]);
        let pool_end = format!("{}.{}.{}.200", octets[0], octets[1], octets[2]);
        let router = format!("{}.{}.{}.1", octets[0], octets[1], octets[2]);

        Self {
            general: GeneralConfig {
                server_name: "NetBork".to_string(),
                bind_ip: "0.0.0.0".to_string(),
                advertise_ip: ip_str.clone(),
                data_dir: "netbork-data".to_string(),
                root_dir: "netbork-data/files".to_string(),
            },
            web_ui: WebUiConfig {
                bind_ip: "0.0.0.0".to_string(),
                port: 6363,
                tls_enabled: false,
                tls_cert_path: None,
                tls_key_path: None,
            },
            http_files: HttpFilesConfig {
                enabled: true,
                bind_ip: "0.0.0.0".to_string(),
                port: 8000,
                tls_enabled: false,
                tls_port: 8443,
                root_dir: "netbork-data/files".to_string(),
                read_only: false,
                enable_webdav: true,
                enable_directory_listing: true,
                max_upload_mb: 16384,
            },
            ftp: FtpConfig {
                enabled: true,
                bind_ip: "0.0.0.0".to_string(),
                port: 2121,
                root_dir: "netbork-data/files".to_string(),
                read_only: false,
                allow_anonymous: true,
                pasv_port_start: 50000,
                pasv_port_end: 50100,
                pasv_advertise_ip: ip_str.clone(),
                users: vec![],
            },
            tftp: TftpConfig {
                enabled: true,
                bind_ip: "0.0.0.0".to_string(),
                port: 6969,
                root_dir: "netbork-data/tftp".to_string(),
                allow_write: false,
                max_blksize: 1468,
                max_windowsize: 16,
                timeout_secs: 3,
                max_retries: 5,
            },
            dns: DnsConfig {
                enabled: false,
                bind_ip: "0.0.0.0".to_string(),
                port: 5353,
                enable_tcp: true,
                local_domain: "lan".to_string(),
                register_dhcp_leases: true,
                upstreams: vec!["1.1.1.1:53".to_string(), "8.8.8.8:53".to_string()],
                cache_enabled: true,
                cache_max_entries: 10_000,
                records: vec![DnsRecordConfig {
                    id: "default-netbork".to_string(),
                    name: "netbork.lan".to_string(),
                    record_type: "A".to_string(),
                    value: ip_str.clone(),
                    ttl: 300,
                    priority: None,
                    enabled: true,
                }],
                blocklist: vec![],
            },
            dhcp: DhcpConfig {
                enabled: false,
                mode: DhcpMode::ProxyOnly,
                bind_ip: "0.0.0.0".to_string(),
                server_ip: ip_str.clone(),
                subnet_mask: "255.255.255.0".to_string(),
                pool_start,
                pool_end,
                router,
                dns_servers: vec![ip_str, "1.1.1.1".to_string()],
                domain_name: "lan".to_string(),
                lease_time_secs: 86400,
                pxe_enabled: true,
                proxy_port: 4011,
                reservations: vec![],
            },
            netboot: NetBootConfig {
                enabled: true,
                mode: NetBootMode::IpxeStudio,
                menu_title: "NetBork Universal Network Boot".to_string(),
                menu_timeout_ms: 15000,
                default_entry_id: Some("local-disk".to_string()),
                http_base_url: String::new(),
                bios_bootfile: "undionly.kpxe".to_string(),
                uefi_x64_bootfile: "ipxe.efi".to_string(),
                uefi_ia32_bootfile: "ipxe-ia32.efi".to_string(),
                uefi_arm64_bootfile: "ipxe-arm64.efi".to_string(),
                uefi_http_boot_enabled: true,
                classic_bios_bootfile: "lpxelinux.0".to_string(),
                classic_uefi_x64_bootfile: "syslinux.efi".to_string(),
                classic_uefi_ia32_bootfile: String::new(),
                classic_uefi_arm64_bootfile: String::new(),
                classic_pxelinux_configfile: String::new(),
                classic_pxelinux_pathprefix: String::new(),
                classic_pxelinux_reboottime: None,
                entries: vec![
                    NetBootEntry {
                        id: "local-disk".to_string(),
                        name: "Boot from Local Disk".to_string(),
                        description: "Exit PXE and continue booting from the local hard drive / SSD".to_string(),
                        os_type: NetBootOsType::LocalDisk,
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
                        tftp_bootfile: String::new(),
                        tftp_uefi_bootfile: String::new(),
                        pxelinux_configfile: String::new(),
                        pxelinux_pathprefix: String::new(),
                        smb_share: String::new(),
                        smb_user: String::new(),
                        smb_password: String::new(),
                        unattend: UnattendForm::default(),
                    },
                    NetBootEntry {
                        id: "alpine-netboot".to_string(),
                        name: "Alpine Linux NetBoot (Template)".to_string(),
                        description: "Lightweight Alpine Linux HTTP netboot template — import an Alpine ISO or place vmlinuz-lts/initramfs-lts".to_string(),
                        os_type: NetBootOsType::LinuxKernel,
                        enabled: true,
                        kernel_path: "netboot/images/alpine/vmlinuz-lts".to_string(),
                        initrd_path: "netboot/images/alpine/initramfs-lts".to_string(),
                        kernel_args: "modules=loop,squashfs,sd-mod,usb-storage quiet console=tty0".to_string(),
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
                        tftp_bootfile: String::new(),
                        tftp_uefi_bootfile: String::new(),
                        pxelinux_configfile: String::new(),
                        pxelinux_pathprefix: String::new(),
                        smb_share: String::new(),
                        smb_user: String::new(),
                        smb_password: String::new(),
                        unattend: UnattendForm::default(),
                    },
                    NetBootEntry {
                        id: "windows-winpe".to_string(),
                        name: "Windows 10/11 Setup via wimboot (Template)".to_string(),
                        description: "Ultra-fast HTTP Windows PE / Installer boot via wimboot + automatic WebDAV setup mapping (BIOS & UEFI)".to_string(),
                        os_type: NetBootOsType::WindowsPeSetup,
                        enabled: true,
                        kernel_path: String::new(),
                        initrd_path: String::new(),
                        kernel_args: String::new(),
                        iso_path: String::new(),
                        wimboot_path: "bootloaders/wimboot".to_string(),
                        bcd_path: "netboot/images/windows/boot/bcd".to_string(),
                        boot_sdi_path: "netboot/images/windows/boot/boot.sdi".to_string(),
                        boot_wim_path: "netboot/images/windows/sources/boot.wim".to_string(),
                        install_share_path: "netboot/images/windows".to_string(),
                        autounattend_xml: String::new(),
                        inject_winpe_script: true,
                        custom_script: String::new(),
                        san_url: String::new(),
                        tftp_bootfile: String::new(),
                        tftp_uefi_bootfile: String::new(),
                        pxelinux_configfile: String::new(),
                        pxelinux_pathprefix: String::new(),
                        smb_share: String::new(),
                        smb_user: String::new(),
                        smb_password: String::new(),
                        unattend: UnattendForm::default(),
                    },
                ],
                mac_bindings: vec![],
            },
        }
    }

    pub fn load_or_create(path: &Path) -> Result<Self> {
        if path.exists() {
            let content = std::fs::read_to_string(path)
                .with_context(|| format!("Failed to read config file {}", path.display()))?;
            let cfg: AppConfig = toml::from_str(&content)
                .with_context(|| format!("Failed to parse TOML config {}", path.display()))?;
            Ok(cfg)
        } else {
            let cfg = Self::default();
            cfg.save(path)?;
            Ok(cfg)
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let serialized = toml::to_string_pretty(self)?;
        std::fs::write(path, serialized)?;
        Ok(())
    }

    pub fn effective_http_base_url(&self) -> String {
        if !self.netboot.http_base_url.trim().is_empty() {
            return self.netboot.http_base_url.trim_end_matches('/').to_string();
        }
        let ip = if !self.general.advertise_ip.is_empty() {
            &self.general.advertise_ip
        } else {
            "127.0.0.1"
        };
        if self.http_files.port == 80 {
            format!("http://{}", ip)
        } else {
            format!("http://{}:{}", ip, self.http_files.port)
        }
    }

    pub fn effective_ui_base_url(&self) -> String {
        let ip = if !self.general.advertise_ip.is_empty() {
            &self.general.advertise_ip
        } else {
            "127.0.0.1"
        };
        let scheme = if self.web_ui.tls_enabled { "https" } else { "http" };
        format!("{}://{}:{}", scheme, ip, self.web_ui.port)
    }

    pub fn data_path(&self) -> PathBuf {
        PathBuf::from(&self.general.data_dir)
    }

    pub fn bootloaders_dir(&self) -> PathBuf {
        self.data_path().join("bootloaders")
    }

    pub fn netboot_images_dir(&self) -> PathBuf {
        PathBuf::from(&self.http_files.root_dir).join("netboot").join("images")
    }

    pub fn ensure_directories(&self) -> Result<()> {
        std::fs::create_dir_all(&self.general.data_dir)?;
        std::fs::create_dir_all(&self.general.root_dir)?;
        std::fs::create_dir_all(&self.http_files.root_dir)?;
        std::fs::create_dir_all(&self.ftp.root_dir)?;
        std::fs::create_dir_all(&self.tftp.root_dir)?;
        std::fs::create_dir_all(self.bootloaders_dir())?;
        std::fs::create_dir_all(self.netboot_images_dir())?;
        Ok(())
    }
}

impl Default for GeneralConfig {
    fn default() -> Self {
        AppConfig::default().general
    }
}
impl Default for WebUiConfig {
    fn default() -> Self {
        AppConfig::default().web_ui
    }
}
impl Default for HttpFilesConfig {
    fn default() -> Self {
        AppConfig::default().http_files
    }
}
impl Default for FtpConfig {
    fn default() -> Self {
        AppConfig::default().ftp
    }
}
impl Default for TftpConfig {
    fn default() -> Self {
        AppConfig::default().tftp
    }
}
impl Default for DnsConfig {
    fn default() -> Self {
        AppConfig::default().dns
    }
}
impl Default for DhcpConfig {
    fn default() -> Self {
        AppConfig::default().dhcp
    }
}
impl Default for NetBootConfig {
    fn default() -> Self {
        AppConfig::default().netboot
    }
}
