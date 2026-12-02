import { memo, useCallback, useEffect, useRef, useState } from 'react';
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Code2,
  Copy,
  Cpu,
  Disc,
  Download,
  Edit3,
  HardDrive,
  Monitor,
  Plus,
  Save,
  Server,
  Sliders,
  Terminal,
  Trash2,
  Upload,
  X,
  XCircle,
} from 'lucide-react';
import { apiFetch, formatBytes } from '../api/client';
import type {
  BootloaderAssetInfo,
  ClassicTftpStatus,
  IsoInspectionResult,
  JobSnapshot,
  NetBootConfig,
  NetBootEntry,
  NetBootMode,
  NetBootOsType,
  OverviewResponse,
  UnattendForm,
  WindowsInfo,
} from '../types';
import ClassicTftpPanel from '../components/ClassicTftpPanel';
import UnattendWizard from '../components/UnattendWizard';
import { useTasks } from '../tasks';
import {
  JobProgressCard,
  PageSkeleton,
  ProgressBar,
  ProgressStats,
  Spinner,
  jobFraction,
} from '../components/Loaders';

interface Props {
  overview: OverviewResponse | null;
  onRefresh: () => void;
  notify: (kind: 'ok' | 'err', text: string) => void;
}

/** Mirrors `UnattendForm::default()` in src/config.rs. */
const defaultUnattend = (): UnattendForm => ({
  enabled: false,
  ui_language: 'en-US',
  input_locale: 'en-US',
  system_locale: 'en-US',
  user_locale: 'en-US',
  time_zone: 'UTC',
  image_name: '',
  image_index: 0,
  product_key: '',
  computer_name: '*',
  owner: '',
  organization: '',
  username: 'admin',
  password: '',
  administrator: true,
  autologon: true,
  autologon_count: 1,
  skip_oobe: true,
  network_location: 'Home',
  enable_rdp: false,
  first_logon_commands: [],
  partition_mode: 'interactive',
  target_disk: 0,
  windows_size_gb: 0,
  windows_label: 'Windows',
  efi_size_mb: 260,
  reserved_size_mb: 500,
  force_wipe: false,
  remove_staging_after_install: true,
});

const EMPTY_ENTRY: NetBootEntry = {
  id: '',
  name: '',
  description: '',
  os_type: 'linux_kernel',
  enabled: true,
  kernel_path: '',
  initrd_path: '',
  kernel_args: 'ip=dhcp',
  iso_path: '',
  wimboot_path: 'bootloaders/wimboot',
  bcd_path: '',
  boot_sdi_path: '',
  boot_wim_path: '',
  install_share_path: '',
  autounattend_xml: '',
  inject_winpe_script: true,
  custom_script: '',
  san_url: '',
  tftp_bootfile: 'lpxelinux.0',
  tftp_uefi_bootfile: '',
  pxelinux_configfile: '',
  pxelinux_pathprefix: '',
  smb_share: '',
  smb_user: '',
  smb_password: '',
  unattend: defaultUnattend(),
};

const CORE_BOOTLOADERS = new Set(['undionly.kpxe', 'ipxe.efi', 'wimboot']);

const OS_TYPE_LABELS: Record<NetBootOsType, string> = {
  linux_kernel: 'Linux Kernel',
  linux_live_iso: 'Linux Live ISO',
  windows_pe_setup: 'Windows Setup',
  windows_wimboot: 'WinPE WIM',
  tftp_chainload: 'TFTP / PXELINUX',
  san_boot: 'SAN / iSCSI',
  custom_ipxe: 'Custom iPXE',
  local_disk: 'Local Disk',
};

const NetBootPage = memo(function NetBootPage({ overview, onRefresh, notify }: Props) {
  const [cfg, setCfg] = useState<NetBootConfig | null>(null);
  const [classicTftp, setClassicTftp] = useState<ClassicTftpStatus | null>(null);
  const [httpBase, setHttpBase] = useState('');
  const [bootloaders, setBootloaders] = useState<BootloaderAssetInfo[]>([]);
  const [bootloadersOpen, setBootloadersOpen] = useState<boolean | null>(null);
  const [pxeOptionsOpen, setPxeOptionsOpen] = useState(false);
  const [isos, setIsos] = useState<Array<{ path: string; name: string; size: number }>>([]);
  const [menuPreview, setMenuPreview] = useState('');
  const [previewLabel, setPreviewLabel] = useState('Master iPXE Menu (/netboot/boot.ipxe)');
  const [copiedPreview, setCopiedPreview] = useState(false);

  // Loading states: long operations run as server-side jobs with live progress over WebSocket
  const { jobs, upsertJob, cancelJob, startUpload } = useTasks();
  const [downloadJobs, setDownloadJobs] = useState<Record<string, string>>({}); // filename -> job id
  const [inspectingIso, setInspectingIso] = useState<string | null>(null);
  const [inspection, setInspection] = useState<{ path: string; res: IsoInspectionResult } | null>(
    null
  );
  const [importJobId, setImportJobId] = useState<string | null>(null);
  const [startingImport, setStartingImport] = useState(false);
  const [uploadingIso, setUploadingIso] = useState(false);
  const [extractFull, setExtractFull] = useState(false);
  const handledJobs = useRef<Set<string>>(new Set());
  const importJob = importJobId ? jobs.find((j) => j.id === importJobId) : undefined;
  const importing = startingImport || importJob?.state === 'running';

  // Entry editor modal state
  const [editing, setEditing] = useState<NetBootEntry | null>(null);
  const [sourceMode, setSourceMode] = useState<'ftp' | 'smb'>('ftp');
  const [winInfo, setWinInfo] = useState<WindowsInfo | null>(null);

  // MAC binding form
  const [bindMac, setBindMac] = useState('');
  const [bindEntryId, setBindEntryId] = useState('');
  const [bindLabel, setBindLabel] = useState('');

  const bootUploadRef = useRef<HTMLInputElement>(null);
  const isoUploadRef = useRef<HTMLInputElement>(null);

  const load = useCallback(async () => {
    try {
      const data = await apiFetch<{
        config: NetBootConfig;
        http_base_url: string;
        bootloaders: BootloaderAssetInfo[];
        isos: Array<{ path: string; name: string; size: number }>;
        menu_preview: string;
        classic_tftp?: ClassicTftpStatus;
      }>('/api/netboot');
      setCfg(data.config);
      setClassicTftp(data.classic_tftp ?? null);
      setHttpBase(data.http_base_url);
      setBootloaders(data.bootloaders);
      setIsos(data.isos);
      setMenuPreview(data.menu_preview);
      setPreviewLabel('Master iPXE Menu (/netboot/boot.ipxe)');
      // Auto-expand bootloaders only on first load if a core asset is missing
      setBootloadersOpen((prev) =>
        prev !== null
          ? prev
          : data.bootloaders.some((b) => CORE_BOOTLOADERS.has(b.filename) && !b.installed)
      );
      if (data.config.entries.length > 0) {
        setBindEntryId((prev) =>
          prev && data.config.entries.some((e) => e.id === prev) ? prev : data.config.entries[0].id
        );
      }
    } catch (e) {
      notify('err', (e as Error).message);
    }
  }, [notify]);

  useEffect(() => {
    load();
  }, [load]);

  // Close editor modal on Escape key
  useEffect(() => {
    if (!editing) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setEditing(null);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [editing]);

  // React once to each tracked job finishing (ISO import / bootloader download).
  useEffect(() => {
    const tracked = new Set<string>([
      ...(importJobId ? [importJobId] : []),
      ...Object.values(downloadJobs),
    ]);
    for (const job of jobs) {
      if (!tracked.has(job.id) || job.state === 'running' || handledJobs.current.has(job.id)) continue;
      handledJobs.current.add(job.id);
      if (job.state === 'done') {
        if (job.kind === 'iso_import') {
          notify('ok', `${job.title.replace(/^Import /, '')} imported into the NetBoot menu`);
          setInspection(null);
        } else {
          notify('ok', `${job.title} finished`);
        }
        load();
      } else if (job.state === 'error') {
        notify('err', job.error || `${job.title} failed`);
      } else if (job.state === 'cancelled') {
        notify('err', `${job.title} cancelled`);
      }
      if (job.kind === 'bootloader_download') {
        setDownloadJobs((m) => {
          const next = { ...m };
          for (const [f, id] of Object.entries(next)) if (id === job.id) delete next[f];
          return next;
        });
      }
    }
  }, [jobs, importJobId, downloadJobs, notify, load]);

  const openEditor = useCallback((entry: NetBootEntry) => {
    setEditing({ ...entry, unattend: entry.unattend ?? defaultUnattend() });
    setSourceMode(entry.smb_share?.trim() ? 'smb' : 'ftp');
    setWinInfo(null);
  }, []);

  const downloadAsset = async (filename: string) => {
    try {
      const res = await apiFetch<{ job: JobSnapshot }>(
        `/api/netboot/bootloaders/${encodeURIComponent(filename)}/download`,
        { method: 'POST' }
      );
      upsertJob(res.job);
      setDownloadJobs((m) => ({ ...m, [filename]: res.job.id }));
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const uploadBootloaderFile = async (files: FileList) => {
    const arr = Array.from(files);
    if (arr.length === 0) return;
    const fd = new FormData();
    arr.forEach((f) => fd.append('file', f, f.name));
    const label = arr.length === 1 ? `Upload ${arr[0].name}` : `Upload ${arr.length} bootloaders`;
    try {
      await startUpload(label, '/api/netboot/bootloaders/upload', fd);
      notify('ok', 'Uploaded bootloader binary');
      load();
    } catch (e) {
      if ((e as Error).name !== 'AbortError') notify('err', (e as Error).message);
    }
  };

  const uploadIsoFiles = async (files: FileList) => {
    const arr = Array.from(files);
    if (arr.length === 0) return;
    setUploadingIso(true);
    const fd = new FormData();
    arr.forEach((f) => fd.append('files', f, f.name));
    const label = arr.length === 1 ? `Upload ${arr[0].name}` : `Upload ${arr.length} ISOs`;
    try {
      await startUpload(label, '/api/files/upload?scope=files&path=isos', fd);
      notify('ok', `Uploaded ${arr.length} ISO file(s) to /isos`);
      load();
    } catch (e) {
      if ((e as Error).name !== 'AbortError') notify('err', (e as Error).message);
    } finally {
      setUploadingIso(false);
    }
  };

  const inspectIso = async (isoPath: string) => {
    setInspectingIso(isoPath);
    try {
      const res = await apiFetch<IsoInspectionResult>('/api/netboot/iso/inspect', {
        method: 'POST',
        body: JSON.stringify({ iso_path: isoPath }),
      });
      setInspection({ path: isoPath, res });
      setExtractFull(res.detected_os === 'windows');
    } catch (e) {
      notify('err', (e as Error).message);
    } finally {
      setInspectingIso(null);
    }
  };

  const importIso = async () => {
    if (!inspection) return;
    setStartingImport(true);
    try {
      const res = await apiFetch<{ job: JobSnapshot }>('/api/netboot/iso/import', {
        method: 'POST',
        body: JSON.stringify({
          iso_path: inspection.path,
          extract_full_tree: extractFull,
        }),
      });
      upsertJob(res.job);
      setImportJobId(res.job.id);
    } catch (e) {
      notify('err', (e as Error).message);
    } finally {
      setStartingImport(false);
    }
  };

  const saveGlobalNetBoot = async (nextCfg?: NetBootConfig) => {
    const payload = nextCfg || cfg;
    if (!payload) return;
    try {
      await apiFetch('/api/netboot/config', {
        method: 'PUT',
        body: JSON.stringify(payload),
      });
      notify('ok', 'NetBoot settings saved');
      load();
      onRefresh();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const saveEntry = async () => {
    if (!editing || !editing.name.trim()) {
      notify('err', 'Profile needs a display name');
      return;
    }
    const payload: NetBootEntry =
      editing.os_type === 'windows_pe_setup' && sourceMode === 'ftp'
        ? { ...editing, smb_share: '', smb_user: '', smb_password: '' }
        : editing;
    try {
      await apiFetch('/api/netboot/entries', {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      notify('ok', `Saved NetBoot profile "${payload.name}"`);
      setEditing(null);
      load();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const deleteEntry = async (id: string) => {
    if (!confirm('Delete this NetBoot profile?')) return;
    try {
      await apiFetch(`/api/netboot/entries/${encodeURIComponent(id)}`, { method: 'DELETE' });
      notify('ok', 'NetBoot profile deleted');
      load();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const previewEntry = async (entry: NetBootEntry) => {
    try {
      const data = await apiFetch<{ script: string }>(
        `/api/netboot/preview?entry_id=${encodeURIComponent(entry.id)}`
      );
      setMenuPreview(data.script);
      setPreviewLabel(`Entry Script (/netboot/entry/${entry.id}.ipxe)`);
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const copyPreview = () => {
    navigator.clipboard.writeText(menuPreview);
    setCopiedPreview(true);
    window.setTimeout(() => setCopiedPreview(false), 1600);
  };

  const addMacBinding = async () => {
    if (!cfg || !bindMac.trim() || !bindEntryId) return;
    const updated: NetBootConfig = {
      ...cfg,
      mac_bindings: [
        ...cfg.mac_bindings.filter((b) => b.mac.toLowerCase() !== bindMac.trim().toLowerCase()),
        { mac: bindMac.trim(), entry_id: bindEntryId, label: bindLabel.trim() },
      ],
    };
    setBindMac('');
    setBindLabel('');
    await saveGlobalNetBoot(updated);
  };

  const removeMacBinding = async (mac: string) => {
    if (!cfg) return;
    const updated: NetBootConfig = {
      ...cfg,
      mac_bindings: cfg.mac_bindings.filter((b) => b.mac !== mac),
    };
    await saveGlobalNetBoot(updated);
  };

  const switchMode = async (mode: NetBootMode) => {
    if (!cfg || cfg.mode === mode) return;
    const next: NetBootConfig = { ...cfg, mode };
    setCfg(next);
    try {
      await apiFetch('/api/netboot/config', {
        method: 'PUT',
        body: JSON.stringify(next),
      });
      notify(
        'ok',
        mode === 'classic_tftp'
          ? 'Switched to Classic TFTP / Custom PXE mode'
          : 'Switched to iPXE NetBoot Studio mode'
      );
      load();
      onRefresh();
    } catch (e) {
      notify('err', (e as Error).message);
      load();
    }
  };

  const applyPreset = (kind: 'ubuntu' | 'windows_pe' | 'pxelinux') => {
    if (kind === 'ubuntu') {
      openEditor({
        ...EMPTY_ENTRY,
        name: 'Ubuntu 24.04 Live / Installer',
        description: 'HTTP Casper live netboot (BIOS & UEFI)',
        os_type: 'linux_live_iso',
        kernel_path: 'netboot/images/ubuntu/casper/vmlinuz',
        initrd_path: 'netboot/images/ubuntu/casper/initrd',
        iso_path: 'isos/ubuntu-24.04-live-server-amd64.iso',
        kernel_args: 'ip=dhcp boot=casper cloud-config-url=/dev/null url=${iso_url} ---',
      });
    } else if (kind === 'pxelinux') {
      openEditor({
        ...EMPTY_ENTRY,
        name: 'Custom PXELINUX / TFTP Menu',
        description: 'Chainloads lpxelinux.0 (BIOS) or syslinux.efi (UEFI) from NetBork TFTP root',
        os_type: 'tftp_chainload',
        tftp_bootfile: 'lpxelinux.0',
        tftp_uefi_bootfile: 'syslinux.efi',
        pxelinux_configfile: '',
        pxelinux_pathprefix: '',
      });
    } else {
      openEditor({
        ...EMPTY_ENTRY,
        name: 'Windows 11 Setup (wimboot HTTP)',
        description: 'Fast HTTP WinPE boot via wimboot with FTP staging or SMB & Unattended Setup',
        os_type: 'windows_pe_setup',
        wimboot_path: 'bootloaders/wimboot',
        bcd_path: 'netboot/images/win11/boot/bcd',
        boot_sdi_path: 'netboot/images/win11/boot/boot.sdi',
        boot_wim_path: 'netboot/images/win11/sources/boot.wim',
        install_share_path: 'netboot/images/win11',
        inject_winpe_script: true,
      });
    }
  };

  if (!cfg) return <PageSkeleton title="Loading NetBoot Studio..." />;

  const installedCount = bootloaders.filter((b) => b.installed).length;
  const coreReady = bootloaders
    .filter((b) => CORE_BOOTLOADERS.has(b.filename))
    .every((b) => b.installed);
  const showBootloaders = bootloadersOpen ?? !coreReady;

  const mode: NetBootMode = cfg.mode ?? 'ipxe_studio';

  return (
    <div className="space-y-5">
      {/* Boot Engine Mode Switcher: iPXE Studio vs Classic TFTP / Custom PXE */}
      <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
        <button
          type="button"
          onClick={() => switchMode('ipxe_studio')}
          className={`text-left p-4 rounded-2xl border transition cursor-pointer ${
            mode === 'ipxe_studio'
              ? 'bg-cyan-500/10 border-cyan-500/50'
              : 'bg-[#0c1322] border-slate-800/80 hover:border-slate-700'
          }`}
        >
          <div className="flex items-center justify-between gap-2 mb-1">
            <span className="font-semibold text-sm text-white flex items-center gap-2">
              <Cpu className="w-4 h-4 text-cyan-400" />
              iPXE NetBoot Studio
            </span>
            <span
              className={`text-[10px] font-mono px-2 py-0.5 rounded-full ${
                mode === 'ipxe_studio'
                  ? 'bg-cyan-500/20 text-cyan-300'
                  : 'bg-slate-800 text-slate-400'
              }`}
            >
              {mode === 'ipxe_studio' ? 'Active' : 'All-in-One HTTP'}
            </span>
          </div>
          <p className="text-xs text-slate-400">
            Ready-made dynamic iPXE menu, ISO Auto-Importer, Windows Unattended Setup, MAC Pinning,
            plus optional TFTP/PXELINUX chainload menu items.
          </p>
        </button>

        <button
          type="button"
          onClick={() => switchMode('classic_tftp')}
          className={`text-left p-4 rounded-2xl border transition cursor-pointer ${
            mode === 'classic_tftp'
              ? 'bg-amber-500/10 border-amber-500/50'
              : 'bg-[#0c1322] border-slate-800/80 hover:border-slate-700'
          }`}
        >
          <div className="flex items-center justify-between gap-2 mb-1">
            <span className="font-semibold text-sm text-white flex items-center gap-2">
              <Terminal className="w-4 h-4 text-amber-400" />
              Classic TFTP / Custom PXE
            </span>
            <span
              className={`text-[10px] font-mono px-2 py-0.5 rounded-full ${
                mode === 'classic_tftp'
                  ? 'bg-amber-500/20 text-amber-300'
                  : 'bg-slate-800 text-slate-400'
              }`}
            >
              {mode === 'classic_tftp' ? 'Active' : 'pxelinux / lpxelinux / GRUB'}
            </span>
          </div>
          <p className="text-xs text-slate-400">
            Advertise <code className="font-mono text-slate-300">lpxelinux.0</code>,{' '}
            <code className="font-mono text-slate-300">pxelinux.0</code>,{' '}
            <code className="font-mono text-slate-300">syslinux.efi</code> or{' '}
            <code className="font-mono text-slate-300">grubx64.efi</code> directly via DHCP → TFTP
            with built-in <code className="font-mono text-slate-300">pxelinux.cfg</code> editor.
          </p>
        </button>
      </div>

      {mode === 'classic_tftp' ? (
        <ClassicTftpPanel
          cfg={cfg}
          setCfg={setCfg}
          status={classicTftp}
          httpBase={httpBase}
          overview={overview}
          onSaveConfig={saveGlobalNetBoot}
          onReload={load}
          onRefreshOverview={onRefresh}
          notify={notify}
        />
      ) : (
      <>
      {/* Compact Collapsible Bootloader Readiness Bar */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl overflow-hidden">
        <div className="px-5 py-3.5 flex flex-wrap items-center justify-between gap-3">
          <button
            type="button"
            onClick={() => setBootloadersOpen(!showBootloaders)}
            className="flex items-center gap-3 text-left cursor-pointer group"
          >
            <div
              className={`w-9 h-9 rounded-xl border flex items-center justify-center shrink-0 ${
                coreReady
                  ? 'bg-emerald-500/15 border-emerald-500/30 text-emerald-400'
                  : 'bg-amber-500/15 border-amber-500/30 text-amber-400'
              }`}
            >
              <Cpu className="w-4 h-4" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-semibold text-white group-hover:text-cyan-200 transition-colors">
                  PXE / iPXE &amp; wimboot Bootloaders
                </h2>
                <span
                  className={`text-[10px] font-mono px-2 py-0.5 rounded-full border ${
                    coreReady
                      ? 'bg-emerald-500/15 text-emerald-300 border-emerald-500/30'
                      : 'bg-amber-500/15 text-amber-300 border-amber-500/30'
                  }`}
                >
                  {installedCount}/{bootloaders.length} Ready
                </span>
              </div>
              {!showBootloaders && (
                <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 mt-1">
                  {bootloaders.map((b) => (
                    <span
                      key={b.filename}
                      className={`inline-flex items-center gap-1 text-[11px] font-mono ${
                        b.installed ? 'text-slate-300' : 'text-slate-500'
                      }`}
                    >
                      {b.installed ? (
                        <CheckCircle2 className="w-3 h-3 text-emerald-400" />
                      ) : (
                        <XCircle className="w-3 h-3 text-slate-600" />
                      )}
                      {b.filename}
                    </span>
                  ))}
                </div>
              )}
            </div>
          </button>

          <div className="flex items-center gap-2">
            <input
              ref={bootUploadRef}
              type="file"
              multiple
              className="hidden"
              onChange={(e) => e.target.files && uploadBootloaderFile(e.target.files)}
            />
            <button
              onClick={() => bootUploadRef.current?.click()}
              className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
            >
              <Upload className="w-3.5 h-3.5" /> Upload
            </button>
            <button
              onClick={() => setBootloadersOpen(!showBootloaders)}
              className="flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-medium bg-slate-800/80 hover:bg-slate-700 text-slate-300 cursor-pointer"
            >
              {showBootloaders ? (
                <>
                  <ChevronDown className="w-3.5 h-3.5" /> Hide
                </>
              ) : (
                <>
                  <ChevronRight className="w-3.5 h-3.5" /> Manage
                </>
              )}
            </button>
          </div>
        </div>

        {showBootloaders && (
          <div className="px-5 pb-5 pt-1 border-t border-slate-800/60">
            <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-5 gap-3 mt-3">
              {bootloaders.map((b) => (
                <div
                  key={b.filename}
                  className="p-3.5 rounded-xl bg-[#070b14] border border-slate-800 flex flex-col justify-between gap-2.5"
                >
                  <div>
                    <div className="flex items-center justify-between gap-1">
                      <span className="font-mono text-xs font-semibold text-white truncate">
                        {b.filename}
                      </span>
                      {b.installed ? (
                        <CheckCircle2 className="w-4 h-4 text-emerald-400 shrink-0" />
                      ) : (
                        <XCircle className="w-4 h-4 text-slate-600 shrink-0" />
                      )}
                    </div>
                    <div className="text-[10px] font-mono text-cyan-400 mt-0.5">{b.arch}</div>
                    <p className="text-[11px] text-slate-400 mt-1.5 leading-snug">{b.description}</p>
                  </div>
                  <BootloaderAction
                    asset={b}
                    job={
                      downloadJobs[b.filename]
                        ? jobs.find((j) => j.id === downloadJobs[b.filename])
                        : undefined
                    }
                    pending={!!downloadJobs[b.filename]}
                    onFetch={() => downloadAsset(b.filename)}
                  />
                </div>
              ))}
            </div>
          </div>
        )}
      </div>

      {/* ISO Auto-Importer (Windows UDF & Linux ISO9660) */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <Disc className="w-4 h-4 text-cyan-400" />
            <div>
              <h3 className="text-sm font-semibold text-white">ISO Auto-Importer</h3>
              <p className="text-xs text-slate-400">
                Windows 10/11/Server (UDF) &amp; Linux (ISO9660) — pure-Rust extraction, zero external tools
              </p>
            </div>
          </div>
          <div className="flex items-center gap-2">
            <input
              ref={isoUploadRef}
              type="file"
              accept=".iso"
              multiple
              className="hidden"
              onChange={(e) => {
                if (e.target.files) uploadIsoFiles(e.target.files);
                e.target.value = '';
              }}
            />
            <button
              disabled={uploadingIso}
              onClick={() => isoUploadRef.current?.click()}
              className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-cyan-500/15 hover:bg-cyan-500/25 text-cyan-200 border border-cyan-500/30 cursor-pointer disabled:opacity-60"
            >
              {uploadingIso ? <Spinner className="w-3.5 h-3.5" /> : <Upload className="w-3.5 h-3.5" />}
              {uploadingIso ? 'Uploading ISO...' : 'Upload ISO'}
            </button>
          </div>
        </div>

        {isos.length === 0 ? (
          <div className="p-4 rounded-xl bg-[#070b14] border border-slate-800/80 text-xs text-slate-400">
            No <code className="font-mono text-slate-300">.iso</code> images found yet. Click{' '}
            <strong className="text-slate-200">Upload ISO</strong> above or drop images into{' '}
            <strong className="text-slate-200">File Servers</strong>.
          </div>
        ) : (
          <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-3 max-h-56 overflow-y-auto pr-1 netbork-scroll">
            {isos.map((iso) => (
              <div
                key={iso.path}
                className="p-3 rounded-xl bg-[#070b14] border border-slate-800 flex items-center justify-between gap-3"
              >
                <div className="min-w-0">
                  <div className="text-xs font-semibold text-white truncate" title={iso.name}>
                    {iso.name}
                  </div>
                  <div className="text-[11px] font-mono text-slate-500 truncate">
                    {iso.path} · {formatBytes(iso.size)}
                  </div>
                </div>
                <button
                  disabled={inspectingIso !== null || importing}
                  onClick={() => inspectIso(iso.path)}
                  className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-cyan-500/20 hover:bg-cyan-500/30 text-cyan-200 border border-cyan-500/30 shrink-0 cursor-pointer disabled:opacity-60 disabled:cursor-wait"
                >
                  {inspectingIso === iso.path && <Spinner className="w-3.5 h-3.5" />}
                  {inspectingIso === iso.path ? 'Scanning...' : 'Inspect'}
                </button>
              </div>
            ))}
          </div>
        )}

        {inspectingIso && (
          <div className="nb-fade-up p-4 rounded-xl bg-[#070b14] border border-cyan-500/30 space-y-2.5 text-xs">
            <div className="flex items-center gap-2 text-cyan-200">
              <Spinner className="w-4 h-4" />
              <span>
                Scanning <span className="font-mono text-white">{inspectingIso}</span> — reading
                UDF / ISO9660 directory tree...
              </span>
            </div>
            <ProgressBar label="Scanning ISO" />
          </div>
        )}

        {inspection && (
          <div className="nb-fade-up p-4 rounded-xl bg-cyan-950/20 border border-cyan-500/40 space-y-3 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <span className="font-semibold text-white">{inspection.res.filename}</span>
                <span className="font-mono px-2 py-0.5 rounded bg-cyan-500/20 text-cyan-300 uppercase text-[11px]">
                  {inspection.res.detected_os}
                </span>
                <span className="font-mono text-slate-400">
                  {inspection.res.format} · {inspection.res.file_count} files ·{' '}
                  {formatBytes(inspection.res.total_size)}
                </span>
              </div>
              <button
                onClick={() => setInspection(null)}
                className="text-slate-400 hover:text-white cursor-pointer"
                aria-label="Close inspection"
              >
                <X className="w-4 h-4" />
              </button>
            </div>
            <div className="grid grid-cols-2 md:grid-cols-3 gap-2 font-mono text-[11px] bg-[#070b14] p-3 rounded-lg border border-slate-800">
              {Object.entries(inspection.res.detected_boot_files)
                .filter(([, v]) => v !== null)
                .map(([k, v]) => (
                  <div key={k} className="truncate" title={`${k}: ${v}`}>
                    <span className="text-slate-500">{k}: </span>
                    <span className="text-emerald-300">{v}</span>
                  </div>
                ))}
            </div>
            <div className="flex flex-wrap items-center justify-between gap-3">
              <label className="flex items-center gap-2 text-slate-300 cursor-pointer">
                <input
                  type="checkbox"
                  className="accent-cyan-500"
                  checked={extractFull}
                  disabled={importing}
                  onChange={(e) => setExtractFull(e.target.checked)}
                />
                Extract entire ISO tree (required for Windows FTP/SMB Setup &amp; Fedora/Arch HTTP repos)
              </label>
              <button
                disabled={importing}
                onClick={importIso}
                className="flex items-center gap-2 px-4 py-2 rounded-lg font-semibold bg-emerald-500 hover:bg-emerald-400 text-slate-950 cursor-pointer disabled:opacity-60 disabled:cursor-wait"
              >
                {importing && <Spinner className="w-4 h-4" />}
                {importing ? 'Importing...' : 'Import to NetBoot Menu'}
              </button>
            </div>
            {importJob && importJob.state === 'running' && (
              <JobProgressCard job={importJob} onCancel={cancelJob} />
            )}
          </div>
        )}

        {/* Keep a failed/cancelled import visible after the inspection panel closes. */}
        {!inspection && importJob && importJob.state !== 'running' && importJob.state !== 'done' && (
          <JobProgressCard job={importJob} onDismiss={() => setImportJobId(null)} />
        )}
      </div>

      {/* Main Split: Boot Menu Profiles + Live iPXE Inspector & MAC Pinning */}
      <div className="grid grid-cols-1 lg:grid-cols-3 gap-5">
        <div className="lg:col-span-2 bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h3 className="text-sm font-semibold text-white">
                NetBoot Menu Profiles ({cfg.entries.length})
              </h3>
              <p className="text-xs text-slate-400">
                Served at <span className="font-mono text-cyan-400">{httpBase}/netboot/boot.ipxe</span>
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              <button
                onClick={() => applyPreset('ubuntu')}
                className="px-2.5 py-1.5 rounded-lg text-[11px] font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
              >
                + Ubuntu
              </button>
              <button
                onClick={() => applyPreset('windows_pe')}
                className="px-2.5 py-1.5 rounded-lg text-[11px] font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
              >
                + Windows
              </button>
              <button
                onClick={() => applyPreset('pxelinux')}
                className="px-2.5 py-1.5 rounded-lg text-[11px] font-medium bg-slate-800 hover:bg-slate-700 text-amber-200 cursor-pointer"
              >
                + PXELINUX
              </button>
              <button
                onClick={() => openEditor({ ...EMPTY_ENTRY })}
                className="flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
              >
                <Plus className="w-3.5 h-3.5" /> New Profile
              </button>
            </div>
          </div>

          <div className="space-y-2.5 max-h-[520px] overflow-y-auto pr-1 netbork-scroll">
            {cfg.entries.length === 0 ? (
              <div className="py-10 text-center text-xs text-slate-500">
                No boot profiles yet. Import an ISO above or click <strong>New Profile</strong>.
              </div>
            ) : (
              cfg.entries.map((e) => {
                const isWin =
                  e.os_type === 'windows_wimboot' || e.os_type === 'windows_pe_setup';
                const isLin =
                  e.os_type === 'linux_kernel' ||
                  e.os_type === 'linux_live_iso' ||
                  e.os_type === 'tftp_chainload';
                const hasRawXml = e.autounattend_xml?.trim() !== '';
                const hasForm = !hasRawXml && e.unattend?.enabled;
                const autoDisk = hasForm && e.unattend?.partition_mode === 'wipe_disk';
                const hasSmb = e.os_type === 'windows_pe_setup' && e.smb_share?.trim() !== '';
                return (
                  <div
                    key={e.id}
                    className="p-3.5 rounded-xl bg-[#070b14] border border-slate-800 hover:border-slate-700 transition-colors flex items-center justify-between gap-3"
                  >
                    <div className="flex items-start gap-3 min-w-0">
                      <div
                        className={`w-8 h-8 rounded-lg flex items-center justify-center shrink-0 mt-0.5 ${
                          isWin
                            ? 'bg-blue-500/15 text-blue-400 border border-blue-500/30'
                            : isLin
                              ? 'bg-amber-500/15 text-amber-400 border border-amber-500/30'
                              : 'bg-slate-800 text-slate-400'
                        }`}
                      >
                        {isWin ? (
                          <Monitor className="w-4 h-4" />
                        ) : isLin ? (
                          <Terminal className="w-4 h-4" />
                        ) : (
                          <HardDrive className="w-4 h-4" />
                        )}
                      </div>
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="text-sm font-semibold text-white truncate">{e.name}</span>
                          <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-slate-800 text-slate-300">
                            {OS_TYPE_LABELS[e.os_type] || e.os_type}
                          </span>
                          {hasForm && (
                            <span
                              className={`text-[10px] px-1.5 py-0.5 rounded border ${
                                autoDisk
                                  ? 'bg-rose-500/15 text-rose-200 border-rose-500/30'
                                  : 'bg-emerald-500/15 text-emerald-300 border-emerald-500/30'
                              }`}
                            >
                              {autoDisk ? 'Unattended · Auto-Disk' : 'Unattended'}
                            </span>
                          )}
                          {hasRawXml && (
                            <span className="text-[10px] px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-300 border border-amber-500/30">
                              Raw XML
                            </span>
                          )}
                          {hasSmb && (
                            <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-cyan-500/15 text-cyan-300">
                              SMB
                            </span>
                          )}
                          {!e.enabled && (
                            <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-rose-500/20 text-rose-300">
                              hidden
                            </span>
                          )}
                        </div>
                        <div className="text-xs text-slate-400 truncate mt-0.5">
                          {e.description || e.id}
                        </div>
                      </div>
                    </div>

                    <div className="flex items-center gap-1 shrink-0">
                      <button
                        onClick={() => previewEntry(e)}
                        title="Preview iPXE script"
                        className="p-1.5 rounded-lg hover:bg-slate-800 text-slate-400 hover:text-cyan-300 cursor-pointer"
                      >
                        <Code2 className="w-4 h-4" />
                      </button>
                      <button
                        onClick={() => openEditor(e)}
                        title="Configure profile"
                        className="flex items-center gap-1 px-2.5 py-1.5 rounded-lg bg-slate-800/80 hover:bg-slate-700 text-xs font-medium text-slate-200 cursor-pointer"
                      >
                        <Edit3 className="w-3.5 h-3.5" /> Configure
                      </button>
                      <button
                        onClick={() => deleteEntry(e.id)}
                        title="Delete"
                        className="p-1.5 rounded-lg hover:bg-rose-500/20 text-slate-400 hover:text-rose-300 cursor-pointer"
                      >
                        <Trash2 className="w-4 h-4" />
                      </button>
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </div>

        {/* Right Column: Live iPXE Script Inspector + MAC Auto-Boot Pinning */}
        <div className="space-y-5">
          <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-semibold text-white truncate">{previewLabel}</span>
              <div className="flex items-center gap-2 shrink-0">
                <button
                  onClick={copyPreview}
                  className="text-[11px] text-slate-400 hover:text-cyan-300 flex items-center gap-1 cursor-pointer"
                  title="Copy script"
                >
                  {copiedPreview ? <Check className="w-3 h-3 text-emerald-400" /> : <Copy className="w-3 h-3" />}
                  {copiedPreview ? 'Copied' : 'Copy'}
                </button>
                <button
                  onClick={load}
                  className="text-[11px] text-cyan-400 hover:underline cursor-pointer"
                >
                  Master Menu
                </button>
              </div>
            </div>
            <pre className="h-60 overflow-auto bg-[#070b14] border border-slate-800 rounded-xl p-3 font-mono text-[11px] text-emerald-300 whitespace-pre netbork-scroll">
              {menuPreview}
            </pre>
          </div>

          <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3 text-xs">
            <h3 className="text-sm font-semibold text-white">MAC Auto-Boot Pinning</h3>
            <p className="text-slate-400">
              Bypass the menu and boot a specific machine directly into one profile.
            </p>
            <div className="space-y-2">
              <input
                value={bindMac}
                onChange={(e) => setBindMac(e.target.value)}
                placeholder="Host MAC (aa:bb:cc:dd:ee:ff)"
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-1.5 font-mono text-white"
              />
              <select
                value={bindEntryId}
                onChange={(e) => setBindEntryId(e.target.value)}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-1.5 text-white"
              >
                {cfg.entries.map((e) => (
                  <option key={e.id} value={e.id}>
                    {e.name}
                  </option>
                ))}
              </select>
              <div className="flex gap-2">
                <input
                  value={bindLabel}
                  onChange={(e) => setBindLabel(e.target.value)}
                  placeholder="Label (e.g. Lab Node 1)"
                  className="flex-1 bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-1.5 text-white"
                />
                <button
                  onClick={addMacBinding}
                  className="px-3 py-1.5 rounded-lg bg-cyan-500 hover:bg-cyan-400 text-slate-950 font-semibold cursor-pointer"
                >
                  Pin
                </button>
              </div>
            </div>

            {cfg.mac_bindings.length > 0 && (
              <div className="space-y-1.5 pt-2 max-h-48 overflow-y-auto pr-1 netbork-scroll">
                {cfg.mac_bindings.map((b) => (
                  <div
                    key={b.mac}
                    className="flex items-center justify-between bg-[#070b14] border border-slate-800 rounded-lg px-2.5 py-1.5 font-mono"
                  >
                    <div className="truncate">
                      <span className="text-cyan-300">{b.mac}</span> →{' '}
                      <span className="text-emerald-300">{b.entry_id}</span>
                    </div>
                    <button
                      onClick={() => removeMacBinding(b.mac)}
                      className="text-slate-500 hover:text-rose-400 cursor-pointer"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      </div>

      {/* Collapsible PXE Bootfile & Menu Options */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl overflow-hidden">
        <button
          type="button"
          onClick={() => setPxeOptionsOpen((o) => !o)}
          className="w-full px-5 py-3.5 flex flex-wrap items-center justify-between gap-3 text-left cursor-pointer"
        >
          <div className="flex items-center gap-2.5">
            <Sliders className="w-4 h-4 text-slate-400" />
            <span className="text-sm font-semibold text-white">PXE Bootfile &amp; Menu Options</span>
            <span className="text-[11px] font-mono text-slate-500 hidden sm:inline">
              {cfg.bios_bootfile} · {cfg.uefi_x64_bootfile} · {cfg.menu_timeout_ms / 1000}s timeout
              {cfg.uefi_http_boot_enabled ? ' · UEFI HTTP Boot ON' : ''}
            </span>
          </div>
          <span className="text-xs text-slate-400 flex items-center gap-1">
            {pxeOptionsOpen ? <ChevronDown className="w-4 h-4" /> : <ChevronRight className="w-4 h-4" />}
            {pxeOptionsOpen ? 'Hide' : 'Configure'}
          </span>
        </button>

        {pxeOptionsOpen && (
          <div className="px-5 pb-5 pt-2 border-t border-slate-800/60 space-y-4">
            <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-4 text-xs">
              <label className="space-y-1">
                <span className="text-slate-400">Menu Title</span>
                <input
                  value={cfg.menu_title}
                  onChange={(e) => setCfg({ ...cfg, menu_title: e.target.value })}
                  className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 text-white"
                />
              </label>
              <label className="space-y-1">
                <span className="text-slate-400">Timeout (ms)</span>
                <input
                  type="number"
                  value={cfg.menu_timeout_ms}
                  onChange={(e) => setCfg({ ...cfg, menu_timeout_ms: Number(e.target.value) })}
                  className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
                />
              </label>
              <label className="space-y-1">
                <span className="text-slate-400">BIOS Bootfile (Arch 0)</span>
                <input
                  value={cfg.bios_bootfile}
                  onChange={(e) => setCfg({ ...cfg, bios_bootfile: e.target.value })}
                  className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
                />
              </label>
              <label className="space-y-1">
                <span className="text-slate-400">UEFI x64 Bootfile (Arch 7/9)</span>
                <input
                  value={cfg.uefi_x64_bootfile}
                  onChange={(e) => setCfg({ ...cfg, uefi_x64_bootfile: e.target.value })}
                  className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
                />
              </label>
              <label className="space-y-1">
                <span className="text-slate-400">UEFI IA32 Bootfile (Arch 6)</span>
                <input
                  value={cfg.uefi_ia32_bootfile}
                  onChange={(e) => setCfg({ ...cfg, uefi_ia32_bootfile: e.target.value })}
                  className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
                />
              </label>
              <label className="space-y-1">
                <span className="text-slate-400">UEFI ARM64 Bootfile (Arch 11)</span>
                <input
                  value={cfg.uefi_arm64_bootfile}
                  onChange={(e) => setCfg({ ...cfg, uefi_arm64_bootfile: e.target.value })}
                  className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
                />
              </label>
            </div>
            <div className="flex flex-wrap items-center justify-between gap-3">
              <label className="inline-flex items-center gap-2 text-xs text-slate-300 cursor-pointer">
                <input
                  type="checkbox"
                  className="accent-cyan-500"
                  checked={cfg.uefi_http_boot_enabled}
                  onChange={(e) => setCfg({ ...cfg, uefi_http_boot_enabled: e.target.checked })}
                />
                Enable Native UEFI HTTP Boot (skips TFTP on modern UEFI firmware)
              </label>
              <button
                onClick={() => saveGlobalNetBoot()}
                className="flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
              >
                <Save className="w-3.5 h-3.5" /> Save Options
              </button>
            </div>
          </div>
        )}
      </div>
      </>
      )}

      {/* Spacious Profile Editor Modal */}
      {editing && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 backdrop-blur-sm p-4"
          onClick={(e) => {
            if (e.target === e.currentTarget) setEditing(null);
          }}
        >
          <div className="nb-fade-up w-full max-w-3xl max-h-[90vh] flex flex-col rounded-2xl border border-slate-700/90 bg-[#0b1222] shadow-2xl shadow-black/70 overflow-hidden">
            {/* Sticky Modal Header */}
            <div className="px-5 py-4 border-b border-slate-800 bg-[#0c1528] flex items-center justify-between gap-3 shrink-0">
              <div>
                <h3 className="text-base font-semibold text-white">
                  {editing.id ? editing.name || editing.id : 'Create NetBoot Profile'}
                </h3>
                <p className="text-xs text-slate-400">
                  {editing.id ? `Profile ID: ${editing.id}` : 'Configure OS boot parameters'}
                </p>
              </div>
              <button
                onClick={() => setEditing(null)}
                aria-label="Close editor"
                className="p-1.5 rounded-lg text-slate-400 hover:text-white hover:bg-slate-800 cursor-pointer"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            {/* Scrollable Modal Body */}
            <div className="p-5 overflow-y-auto space-y-4 text-xs netbork-scroll">
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <label className="space-y-1">
                  <span className="text-[11px] font-medium text-slate-300">Display Name</span>
                  <input
                    value={editing.name}
                    onChange={(e) => setEditing({ ...editing, name: e.target.value })}
                    placeholder="Windows 11 Pro / Ubuntu 24.04"
                    className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 text-white focus:outline-none focus:border-cyan-500/70"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-[11px] font-medium text-slate-300">Boot Type</span>
                  <select
                    value={editing.os_type}
                    onChange={(e) =>
                      setEditing({ ...editing, os_type: e.target.value as NetBootOsType })
                    }
                    className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 text-white focus:outline-none focus:border-cyan-500/70"
                  >
                    <option value="linux_kernel">Linux Kernel + Initrd (HTTP)</option>
                    <option value="linux_live_iso">Linux Live ISO (Casper/Fetch/SAN)</option>
                    <option value="windows_pe_setup">
                      Windows 10/11/Server Setup (wimboot + WinPE)
                    </option>
                    <option value="windows_wimboot">Windows PE / WIM Direct (wimboot)</option>
                    <option value="tftp_chainload">
                      TFTP / PXELINUX Chainload (lpxelinux.0 / pxelinux.0 / GRUB)
                    </option>
                    <option value="san_boot">SAN / iSCSI / HTTP ISO Boot</option>
                    <option value="custom_ipxe">Custom iPXE Script</option>
                    <option value="local_disk">Exit to Local Disk</option>
                  </select>
                </label>
              </div>

              {/* Linux Kernel / Live ISO */}
              {(editing.os_type === 'linux_kernel' || editing.os_type === 'linux_live_iso') && (
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 font-mono p-4 rounded-xl bg-[#090f1d] border border-slate-800">
                  <label className="space-y-1">
                    <span className="font-sans text-[11px] font-medium text-slate-300">
                      Kernel Path (relative to Shared Files)
                    </span>
                    <input
                      value={editing.kernel_path}
                      onChange={(e) => setEditing({ ...editing, kernel_path: e.target.value })}
                      placeholder="netboot/images/ubuntu/casper/vmlinuz"
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="font-sans text-[11px] font-medium text-slate-300">
                      Initrd Path
                    </span>
                    <input
                      value={editing.initrd_path}
                      onChange={(e) => setEditing({ ...editing, initrd_path: e.target.value })}
                      placeholder="netboot/images/ubuntu/casper/initrd"
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="sm:col-span-2 space-y-1">
                    <span className="font-sans text-[11px] font-medium text-slate-300">
                      Kernel Cmdline Args (supports ${'{base}'} &amp; ${'{iso_url}'})
                    </span>
                    <input
                      value={editing.kernel_args}
                      onChange={(e) => setEditing({ ...editing, kernel_args: e.target.value })}
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  {editing.os_type === 'linux_live_iso' && (
                    <label className="sm:col-span-2 space-y-1">
                      <span className="font-sans text-[11px] font-medium text-slate-300">
                        ISO Path (relative to Shared Files)
                      </span>
                      <input
                        value={editing.iso_path}
                        onChange={(e) => setEditing({ ...editing, iso_path: e.target.value })}
                        placeholder="isos/ubuntu-24.04.iso"
                        className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                      />
                    </label>
                  )}
                </div>
              )}

              {/* Windows Setup: Clean Install Source + Unattended Wizard + Collapsible Boot Files */}
              {editing.os_type === 'windows_pe_setup' && (
                <div className="space-y-4">
                  {/* Install Source Picker */}
                  <div className="rounded-xl border border-slate-800 bg-[#090f1d] p-4 space-y-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <Server className="w-4 h-4 text-cyan-400" />
                        <span className="text-sm font-semibold text-white">Install Source</span>
                      </div>
                      <div className="inline-flex p-0.5 rounded-lg bg-[#070b14] border border-slate-800">
                        <button
                          type="button"
                          onClick={() => setSourceMode('ftp')}
                          className={`px-3 py-1 rounded-md text-xs font-medium cursor-pointer transition ${
                            sourceMode === 'ftp'
                              ? 'bg-cyan-500/20 text-cyan-200 border border-cyan-500/35'
                              : 'text-slate-400 hover:text-white border border-transparent'
                          }`}
                        >
                          NetBork FTP Staging (Zero-Config)
                        </button>
                        <button
                          type="button"
                          onClick={() => setSourceMode('smb')}
                          className={`px-3 py-1 rounded-md text-xs font-medium cursor-pointer transition ${
                            sourceMode === 'smb'
                              ? 'bg-cyan-500/20 text-cyan-200 border border-cyan-500/35'
                              : 'text-slate-400 hover:text-white border border-transparent'
                          }`}
                        >
                          SMB Share (Optional)
                        </button>
                      </div>
                    </div>

                    {sourceMode === 'ftp' ? (
                      <div className="text-xs">
                        {winInfo ? (
                          winInfo.ftp_staging_ready ? (
                            <div className="flex items-center gap-2 text-emerald-300">
                              <CheckCircle2 className="w-4 h-4 shrink-0" />
                              <span>
                                Ready — WinPE downloads{' '}
                                <code className="font-mono">
                                  {winInfo.install_image?.file || 'install.wim'}
                                </code>
                                {winInfo.install_image
                                  ? ` (${formatBytes(winInfo.install_image.bytes)})`
                                  : ''}{' '}
                                over NetBork FTP onto a temporary partition. No SMB share needed.
                              </span>
                            </div>
                          ) : (
                            <div className="flex items-start gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 p-2.5 text-amber-200">
                              <AlertTriangle className="w-4 h-4 mt-0.5 shrink-0" />
                              <span>
                                FTP staging not ready: {winInfo.ftp_staging_reason || 'check FTP server settings'}
                              </span>
                            </div>
                          )
                        ) : (
                          <div className="text-slate-400">
                            WinPE automatically downloads <code className="font-mono">install.wim</code> from
                            NetBork&apos;s built-in FTP server onto a temporary staging partition — no
                            Windows file share required.
                          </div>
                        )}
                      </div>
                    ) : (
                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 font-mono">
                        <label className="sm:col-span-2 space-y-1">
                          <span className="font-sans text-[11px] font-medium text-slate-300">
                            SMB Share UNC Path (streams directly without staging partition)
                          </span>
                          <input
                            value={editing.smb_share ?? ''}
                            onChange={(e) => setEditing({ ...editing, smb_share: e.target.value })}
                            placeholder="\\192.168.1.10\win11"
                            className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                          />
                        </label>
                        <label className="space-y-1">
                          <span className="font-sans text-[11px] font-medium text-slate-300">
                            SMB Username (optional)
                          </span>
                          <input
                            value={editing.smb_user ?? ''}
                            onChange={(e) => setEditing({ ...editing, smb_user: e.target.value })}
                            placeholder="SERVER\installer"
                            className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                          />
                        </label>
                        <label className="space-y-1">
                          <span className="font-sans text-[11px] font-medium text-slate-300">
                            SMB Password (use a read-only account)
                          </span>
                          <input
                            type="password"
                            value={editing.smb_password ?? ''}
                            onChange={(e) =>
                              setEditing({ ...editing, smb_password: e.target.value })
                            }
                            className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                          />
                        </label>
                      </div>
                    )}
                  </div>

                  {/* Unattended Install Wizard */}
                  <UnattendWizard
                    value={editing.unattend ?? defaultUnattend()}
                    onChange={(u) => setEditing({ ...editing, unattend: u })}
                    entryId={cfg.entries.some((x) => x.id === editing.id) ? editing.id : ''}
                    rawOverride={editing.autounattend_xml}
                    smbShare={sourceMode === 'smb' ? (editing.smb_share ?? '') : ''}
                    onInfoLoaded={setWinInfo}
                  />

                  {/* Boot Files & Raw XML Override (collapsed when auto-filled) */}
                  <details
                    className="rounded-xl border border-slate-800 bg-[#090f1d] px-4 py-3"
                    open={!editing.boot_wim_path.trim() || editing.autounattend_xml.trim() !== ''}
                  >
                    <summary className="cursor-pointer text-xs font-semibold text-slate-300 hover:text-white select-none flex items-center justify-between">
                      <span>Boot Files &amp; Advanced (wimboot, BCD, raw autounattend.xml)</span>
                      <span className="font-mono text-[11px] font-normal text-slate-500">
                        {editing.install_share_path || 'paths'}
                      </span>
                    </summary>
                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 font-mono mt-3 pt-3 border-t border-slate-800/70">
                      <label className="space-y-1">
                        <span className="font-sans text-[11px] text-slate-400">wimboot Binary</span>
                        <input
                          value={editing.wimboot_path}
                          onChange={(e) => setEditing({ ...editing, wimboot_path: e.target.value })}
                          className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                        />
                      </label>
                      <label className="space-y-1">
                        <span className="font-sans text-[11px] text-slate-400">boot.wim Path</span>
                        <input
                          value={editing.boot_wim_path}
                          onChange={(e) => setEditing({ ...editing, boot_wim_path: e.target.value })}
                          className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                        />
                      </label>
                      <label className="space-y-1">
                        <span className="font-sans text-[11px] text-slate-400">BCD Path</span>
                        <input
                          value={editing.bcd_path}
                          onChange={(e) => setEditing({ ...editing, bcd_path: e.target.value })}
                          className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                        />
                      </label>
                      <label className="space-y-1">
                        <span className="font-sans text-[11px] text-slate-400">boot.sdi Path</span>
                        <input
                          value={editing.boot_sdi_path}
                          onChange={(e) => setEditing({ ...editing, boot_sdi_path: e.target.value })}
                          className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                        />
                      </label>
                      <label className="sm:col-span-2 space-y-1">
                        <span className="font-sans text-[11px] text-slate-400">
                          Extracted Windows ISO Directory (relative to Shared Files)
                        </span>
                        <input
                          value={editing.install_share_path}
                          onChange={(e) =>
                            setEditing({ ...editing, install_share_path: e.target.value })
                          }
                          className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                        />
                      </label>
                      <label className="sm:col-span-2 flex items-center gap-2 font-sans text-slate-300 cursor-pointer">
                        <input
                          type="checkbox"
                          className="accent-cyan-500"
                          checked={editing.inject_winpe_script}
                          onChange={(e) =>
                            setEditing({ ...editing, inject_winpe_script: e.target.checked })
                          }
                        />
                        Inject dynamic winpeshl.ini + startnet.cmd into WinPE RAM disk
                      </label>
                      <label className="sm:col-span-2 space-y-1 font-sans">
                        <span className="text-[11px] text-slate-400">
                          Raw autounattend.xml Override (verbatim — takes priority over wizard &amp; ISO file)
                        </span>
                        <textarea
                          rows={4}
                          value={editing.autounattend_xml}
                          onChange={(e) =>
                            setEditing({ ...editing, autounattend_xml: e.target.value })
                          }
                          placeholder="<!-- Optional complete Windows Unattended XML -->"
                          className="w-full bg-[#070b14] border border-slate-700 rounded-lg p-2.5 font-mono text-slate-200"
                        />
                      </label>
                    </div>
                  </details>
                </div>
              )}

              {/* Direct WinPE WIM */}
              {editing.os_type === 'windows_wimboot' && (
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 font-mono p-4 rounded-xl bg-[#090f1d] border border-slate-800">
                  <label className="space-y-1">
                    <span className="font-sans text-[11px] text-slate-400">wimboot Binary Path</span>
                    <input
                      value={editing.wimboot_path}
                      onChange={(e) => setEditing({ ...editing, wimboot_path: e.target.value })}
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="font-sans text-[11px] text-slate-400">boot.wim Path</span>
                    <input
                      value={editing.boot_wim_path}
                      onChange={(e) => setEditing({ ...editing, boot_wim_path: e.target.value })}
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="font-sans text-[11px] text-slate-400">BCD Path</span>
                    <input
                      value={editing.bcd_path}
                      onChange={(e) => setEditing({ ...editing, bcd_path: e.target.value })}
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="font-sans text-[11px] text-slate-400">boot.sdi Path</span>
                    <input
                      value={editing.boot_sdi_path}
                      onChange={(e) => setEditing({ ...editing, boot_sdi_path: e.target.value })}
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                </div>
              )}

              {editing.os_type === 'tftp_chainload' && (
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 font-mono p-4 rounded-xl bg-[#090f1d] border border-slate-800">
                  <label className="space-y-1">
                    <span className="font-sans text-[11px] font-medium text-slate-300">
                      BIOS TFTP Bootfile (from TFTP Root)
                    </span>
                    <input
                      value={editing.tftp_bootfile ?? ''}
                      onChange={(e) => setEditing({ ...editing, tftp_bootfile: e.target.value })}
                      placeholder="lpxelinux.0"
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="font-sans text-[11px] font-medium text-slate-300">
                      UEFI TFTP Bootfile (optional — auto-selected on EFI)
                    </span>
                    <input
                      value={editing.tftp_uefi_bootfile ?? ''}
                      onChange={(e) =>
                        setEditing({ ...editing, tftp_uefi_bootfile: e.target.value })
                      }
                      placeholder="syslinux.efi or grubx64.efi"
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="font-sans text-[11px] text-slate-400">
                      PXELINUX Config File (Opt 209, optional)
                    </span>
                    <input
                      value={editing.pxelinux_configfile ?? ''}
                      onChange={(e) =>
                        setEditing({ ...editing, pxelinux_configfile: e.target.value })
                      }
                      placeholder="pxelinux.cfg/default"
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="font-sans text-[11px] text-slate-400">
                      PXELINUX Path Prefix (Opt 210, optional)
                    </span>
                    <input
                      value={editing.pxelinux_pathprefix ?? ''}
                      onChange={(e) =>
                        setEditing({ ...editing, pxelinux_pathprefix: e.target.value })
                      }
                      placeholder="${http_base}/pxe/"
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <p className="sm:col-span-2 font-sans text-[11px] text-slate-400">
                    Chains directly into your TFTP bootfile (<code className="font-mono">lpxelinux.0</code> /{' '}
                    <code className="font-mono">pxelinux.0</code>) while keeping the rest of NetBoot Studio available.
                    PXELINUX then automatically fetches <code className="font-mono">pxelinux.cfg/*</code>,{' '}
                    <code className="font-mono">vmlinuz</code>, and <code className="font-mono">initrd</code> from your TFTP root.
                  </p>
                </div>
              )}

              {editing.os_type === 'san_boot' && (
                <label className="block space-y-1 font-mono">
                  <span className="font-sans text-[11px] text-slate-300">SAN / iSCSI / HTTP URL</span>
                  <input
                    value={editing.san_url}
                    onChange={(e) => setEditing({ ...editing, san_url: e.target.value })}
                    placeholder="iscsi:192.168.1.10::::iqn.2026-01.lan.netbork:win11"
                    className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                  />
                </label>
              )}

              {editing.os_type === 'custom_ipxe' && (
                <label className="block space-y-1 font-mono">
                  <span className="font-sans text-[11px] text-slate-300">Custom iPXE Script</span>
                  <textarea
                    rows={6}
                    value={editing.custom_script}
                    onChange={(e) => setEditing({ ...editing, custom_script: e.target.value })}
                    className="w-full bg-[#070b14] border border-slate-700 rounded-lg p-2.5 text-slate-200"
                  />
                </label>
              )}
            </div>

            {/* Sticky Modal Footer */}
            <div className="px-5 py-3.5 border-t border-slate-800 bg-[#0c1528] flex flex-wrap items-center justify-between gap-3 shrink-0 text-xs">
              <label className="flex items-center gap-2 text-slate-300 cursor-pointer">
                <input
                  type="checkbox"
                  className="accent-cyan-500"
                  checked={editing.enabled}
                  onChange={(e) => setEditing({ ...editing, enabled: e.target.checked })}
                />
                Show in boot menu
              </label>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => setEditing(null)}
                  className="px-3.5 py-2 rounded-lg font-medium bg-slate-800 hover:bg-slate-700 text-slate-300 cursor-pointer"
                >
                  Cancel
                </button>
                <button
                  type="button"
                  onClick={saveEntry}
                  className="flex items-center gap-1.5 px-4 py-2 rounded-lg font-semibold bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
                >
                  <Save className="w-3.5 h-3.5" /> Save Profile
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
});

export default NetBootPage;

/** Bootloader card footer: live download progress while a fetch job runs, otherwise status + button. */
function BootloaderAction({
  asset,
  job,
  pending,
  onFetch,
}: {
  asset: BootloaderAssetInfo;
  job: JobSnapshot | undefined;
  pending: boolean;
  onFetch: () => void;
}) {
  const busy = pending && (!job || job.state === 'running');
  return (
    <div className="space-y-1.5">
      {busy ? (
        <div className="space-y-1">
          <ProgressBar
            value={job ? jobFraction(job) : null}
            size="sm"
            label={`Downloading ${asset.filename}`}
          />
          {job && <ProgressStats done={job.done_bytes} total={job.total_bytes} rate={job.rate_bps} />}
        </div>
      ) : (
        asset.installed &&
        asset.size_bytes != null && (
          <div className="text-[10px] font-mono text-emerald-400/90">
            Ready · {formatBytes(asset.size_bytes)}
          </div>
        )
      )}
      <button
        disabled={busy}
        onClick={onFetch}
        className="w-full flex items-center justify-center gap-1.5 py-1.5 rounded-lg text-[11px] font-medium bg-cyan-500/15 hover:bg-cyan-500/25 text-cyan-300 border border-cyan-500/30 cursor-pointer disabled:opacity-60 disabled:cursor-wait"
      >
        {busy ? <Spinner className="w-3 h-3" /> : <Download className="w-3 h-3" />}
        {busy ? 'Downloading...' : asset.installed ? 'Re-fetch' : 'Fetch Official'}
      </button>
    </div>
  );
}
