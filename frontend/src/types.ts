export interface NetworkInterfaceInfo {
  name: string;
  ip: string;
  netmask: string | null;
  is_loopback: boolean;
  is_ipv4: boolean;
}

export interface ServiceStatus {
  id: 'http_files' | 'https_files' | 'ftp' | 'tftp' | 'dns' | 'dhcp' | 'proxy_dhcp';
  name: string;
  state: 'stopped' | 'starting' | 'running' | 'error';
  bind_addr: string | null;
  last_error: string | null;
  started_at: string | null;
}

export interface MetricsSnapshot {
  uptime_secs: number;
  http_requests: number;
  webdav_requests: number;
  ftp_commands: number;
  ftp_active_sessions: number;
  tftp_transfers: number;
  dns_queries: number;
  dns_cache_hits: number;
  dns_blocked: number;
  dhcp_packets: number;
  dhcp_active_leases: number;
  netboot_boots: number;
  active_transfers?: number;
  active_http_transfers?: number;
  active_tftp_transfers?: number;
  active_ftp_transfers?: number;
  bytes_tx: number;
  bytes_rx: number;
  tx_bps: number;
  rx_bps: number;
}

export interface TelemetryEvent {
  id: number;
  timestamp: string;
  service: string;
  level: string;
  client: string | null;
  message: string;
}

export interface ActiveTransfer {
  id: string;
  protocol: string;
  client: string;
  direction: string;
  filename: string;
  bytes_transferred: number;
  total_bytes: number | null;
  started_at: string;
  /** Server-measured elapsed time (avoids browser/server clock skew). */
  elapsed_ms?: number;
}

export type JobState = 'running' | 'done' | 'error' | 'cancelled';

export interface JobSnapshot {
  id: string;
  kind: 'iso_import' | 'bootloader_download' | string;
  title: string;
  state: JobState;
  done_bytes: number;
  total_bytes: number;
  done_items: number;
  total_items: number;
  current: string;
  rate_bps: number;
  elapsed_ms: number;
  started_at: string;
  finished_at: string | null;
  error: string | null;
  result: unknown;
}

/** Client-side upload tracked by the global task tray. */
export interface UploadTask {
  id: string;
  label: string;
  loaded: number;
  total: number;
  rate_bps: number;
  started: number;
  state: 'running' | 'done' | 'error' | 'cancelled';
  error?: string;
  cancel?: () => void;
}

export interface OverviewResponse {
  version: string;
  server_name: string;
  advertise_ip: string;
  http_base_url: string;
  ui_base_url: string;
  metrics: MetricsSnapshot;
  services: ServiceStatus[];
  transfers: ActiveTransfer[];
  events: TelemetryEvent[];
  interfaces: NetworkInterfaceInfo[];
  ports: Record<string, number>;
}

export interface FileEntryDto {
  name: string;
  path: string;
  is_dir: boolean;
  size: number;
  modified: string;
  mime: string;
}

export interface DnsRecordConfig {
  id: string;
  name: string;
  record_type: string;
  value: string;
  ttl: number;
  priority?: number | null;
  enabled: boolean;
}

export interface DnsConfig {
  enabled: boolean;
  bind_ip: string;
  port: number;
  enable_tcp: boolean;
  local_domain: string;
  register_dhcp_leases: boolean;
  upstreams: string[];
  cache_enabled: boolean;
  cache_max_entries: number;
  records: DnsRecordConfig[];
  blocklist: string[];
}

export interface DnsQueryLogEntry {
  id: number;
  timestamp: string;
  client_ip: string;
  qname: string;
  qtype: string;
  status: string;
  answer: string;
  latency_us: number;
}

export interface DhcpReservation {
  mac: string;
  ip: string;
  hostname: string;
  boot_entry_id?: string | null;
}

export interface DhcpConfig {
  enabled: boolean;
  mode: 'full' | 'proxy_only';
  bind_ip: string;
  server_ip: string;
  subnet_mask: string;
  pool_start: string;
  pool_end: string;
  router: string;
  dns_servers: string[];
  domain_name: string;
  lease_time_secs: number;
  pxe_enabled: boolean;
  proxy_port: number;
  reservations: DhcpReservation[];
}

export interface DhcpLease {
  mac: string;
  ip: string;
  hostname: string;
  expires_at: string;
  is_static: boolean;
  vendor_class: string | null;
  client_arch: string | null;
  last_seen: string;
}

export type NetBootMode = 'ipxe_studio' | 'classic_tftp';

export type NetBootOsType =
  | 'linux_kernel'
  | 'linux_live_iso'
  | 'windows_wimboot'
  | 'windows_pe_setup'
  | 'tftp_chainload'
  | 'custom_ipxe'
  | 'san_boot'
  | 'local_disk';

export interface NetBootEntry {
  id: string;
  name: string;
  description: string;
  os_type: NetBootOsType;
  enabled: boolean;
  kernel_path: string;
  initrd_path: string;
  kernel_args: string;
  iso_path: string;
  wimboot_path: string;
  bcd_path: string;
  boot_sdi_path: string;
  boot_wim_path: string;
  install_share_path: string;
  autounattend_xml: string;
  inject_winpe_script: boolean;
  custom_script: string;
  san_url: string;
  /** Classic TFTP / PXELINUX chainload fields */
  tftp_bootfile: string;
  tftp_uefi_bootfile: string;
  pxelinux_configfile: string;
  pxelinux_pathprefix: string;
  /** UNC path of an SMB share holding the extracted Windows ISO (tried before WebDAV). */
  smb_share: string;
  smb_user: string;
  smb_password: string;
  /** Unattended-install form; NetBork generates the answer file from it when `enabled`. */
  unattend: UnattendForm;
}

export type UnattendPartitionMode = 'interactive' | 'wipe_disk';

export interface UnattendForm {
  enabled: boolean;
  ui_language: string;
  input_locale: string;
  system_locale: string;
  user_locale: string;
  time_zone: string;
  image_name: string;
  image_index: number;
  product_key: string;
  computer_name: string;
  owner: string;
  organization: string;
  username: string;
  password: string;
  administrator: boolean;
  autologon: boolean;
  autologon_count: number;
  skip_oobe: boolean;
  network_location: string;
  enable_rdp: boolean;
  first_logon_commands: string[];
  partition_mode: UnattendPartitionMode;
  target_disk: number;
  /** Windows partition size in GB; 0 = all remaining space. */
  windows_size_gb: number;
  windows_label: string;
  efi_size_mb: number;
  reserved_size_mb: number;
  force_wipe: boolean;
  remove_staging_after_install: boolean;
}

export interface WimImage {
  index: number;
  name: string;
  description: string;
  edition_id: string;
  total_bytes: number;
}

/** GET /api/netboot/entries/{id}/windows-info */
export interface WindowsInfo {
  entry_id: string;
  extracted_tree: boolean;
  install_image: { file: string; bytes: number } | null;
  images: WimImage[];
  images_error: string | null;
  iso_answer_file: boolean;
  iso_answer_file_bytes: number | null;
  active_answer_source: 'override' | 'form' | 'iso' | null;
  ftp_staging_ready: boolean;
  ftp_staging_reason: string | null;
}

export interface UnattendPreviewLayout {
  layout: 'gpt' | 'mbr';
  windows_partition_id: number;
  xml: string;
  warnings: string[];
}

/** POST /api/netboot/unattend/preview */
export interface UnattendPreview {
  gpt: UnattendPreviewLayout;
  mbr: UnattendPreviewLayout;
}

export interface MacBootBinding {
  mac: string;
  entry_id: string;
  label: string;
}

export interface NetBootConfig {
  enabled: boolean;
  mode: NetBootMode;
  menu_title: string;
  menu_timeout_ms: number;
  default_entry_id: string | null;
  http_base_url: string;
  bios_bootfile: string;
  uefi_x64_bootfile: string;
  uefi_ia32_bootfile: string;
  uefi_arm64_bootfile: string;
  uefi_http_boot_enabled: boolean;
  classic_bios_bootfile: string;
  classic_uefi_x64_bootfile: string;
  classic_uefi_ia32_bootfile: string;
  classic_uefi_arm64_bootfile: string;
  classic_pxelinux_configfile: string;
  classic_pxelinux_pathprefix: string;
  classic_pxelinux_reboottime: number | null;
  entries: NetBootEntry[];
  mac_bindings: MacBootBinding[];
}

export interface ClassicTftpBootfileStatus {
  filename: string;
  found: boolean;
  location: string | null;
}

export interface ClassicTftpStatus {
  tftp_root: string;
  tftp_port: number;
  tftp_port_standard: boolean;
  bios: ClassicTftpBootfileStatus;
  uefi_x64: ClassicTftpBootfileStatus;
  uefi_ia32: ClassicTftpBootfileStatus;
  uefi_arm64: ClassicTftpBootfileStatus;
  ldlinux_c32_found: boolean;
  pxelinux_cfg_default_exists: boolean;
  pxelinux_cfg_count: number;
  pxelinux_cfg_files: string[];
  tftp_entry_count: number;
  tftp_entries: string[];
}

export interface BootloaderAssetInfo {
  filename: string;
  label: string;
  arch: string;
  description: string;
  download_url: string;
  installed: boolean;
  size_bytes: number | null;
  sha256: string | null;
}

export interface IsoInspectionResult {
  filename: string;
  format: string;
  volume_label: string;
  detected_os: string;
  file_count: number;
  total_size: number;
  detected_boot_files: {
    kernel: string | null;
    initrd: string | null;
    bcd: string | null;
    boot_sdi: string | null;
    boot_wim: string | null;
    install_wim: string | null;
    squashfs: string | null;
  };
  sample_files: string[];
}

export interface AppConfig {
  general: {
    server_name: string;
    bind_ip: string;
    advertise_ip: string;
    data_dir: string;
    root_dir: string;
  };
  web_ui: {
    bind_ip: string;
    port: number;
    tls_enabled: boolean;
    tls_cert_path: string | null;
    tls_key_path: string | null;
  };
  http_files: {
    enabled: boolean;
    bind_ip: string;
    port: number;
    tls_enabled: boolean;
    tls_port: number;
    root_dir: string;
    read_only: boolean;
    enable_webdav: boolean;
    enable_directory_listing: boolean;
    max_upload_mb: number;
  };
  ftp: {
    enabled: boolean;
    bind_ip: string;
    port: number;
    root_dir: string;
    read_only: boolean;
    allow_anonymous: boolean;
    pasv_port_start: number;
    pasv_port_end: number;
    pasv_advertise_ip: string;
    users: Array<{
      username: string;
      password: string;
      read_only: boolean;
      home_subdir: string | null;
    }>;
  };
  tftp: {
    enabled: boolean;
    bind_ip: string;
    port: number;
    root_dir: string;
    allow_write: boolean;
    max_blksize: number;
    max_windowsize: number;
    timeout_secs: number;
    max_retries: number;
  };
  dns: DnsConfig;
  dhcp: DhcpConfig;
  netboot: NetBootConfig;
}
