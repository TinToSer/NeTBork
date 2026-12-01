import { useCallback, useEffect, useRef, useState } from 'react';
import {
  CheckCircle2,
  Code2,
  Cpu,
  Disc,
  Download,
  Edit3,
  HardDrive,
  Monitor,
  Plus,
  Save,
  Terminal,
  Trash2,
  Upload,
  XCircle,
} from 'lucide-react';
import { apiFetch, formatBytes } from '../api/client';
import type {
  BootloaderAssetInfo,
  IsoInspectionResult,
  JobSnapshot,
  NetBootConfig,
  NetBootEntry,
  NetBootOsType,
  OverviewResponse,
  UnattendForm,
} from '../types';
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
  smb_share: '',
  smb_user: '',
  smb_password: '',
  unattend: defaultUnattend(),
};

export default function NetBootPage({ onRefresh, notify }: Props) {
  const [cfg, setCfg] = useState<NetBootConfig | null>(null);
  const [httpBase, setHttpBase] = useState('');
  const [bootloaders, setBootloaders] = useState<BootloaderAssetInfo[]>([]);
  const [isos, setIsos] = useState<Array<{ path: string; name: string; size: number }>>([]);
  const [menuPreview, setMenuPreview] = useState('');
  const [previewLabel, setPreviewLabel] = useState('Master iPXE Menu (/netboot/boot.ipxe)');

  // Loading states: long operations run as server-side jobs with live progress over WebSocket
  const { jobs, upsertJob, cancelJob, startUpload } = useTasks();
  const [downloadJobs, setDownloadJobs] = useState<Record<string, string>>({}); // filename -> job id
  const [inspectingIso, setInspectingIso] = useState<string | null>(null);
  const [inspection, setInspection] = useState<{ path: string; res: IsoInspectionResult } | null>(
    null
  );
  const [importJobId, setImportJobId] = useState<string | null>(null);
  const [startingImport, setStartingImport] = useState(false);
  const [extractFull, setExtractFull] = useState(false);
  const handledJobs = useRef<Set<string>>(new Set());
  const importJob = importJobId ? jobs.find((j) => j.id === importJobId) : undefined;
  const importing = startingImport || importJob?.state === 'running';

  // Entry editor
  const [editing, setEditing] = useState<NetBootEntry | null>(null);

  // MAC binding form
  const [bindMac, setBindMac] = useState('');
  const [bindEntryId, setBindEntryId] = useState('');
  const [bindLabel, setBindLabel] = useState('');

  const bootUploadRef = useRef<HTMLInputElement>(null);

  const load = useCallback(async () => {
    try {
      const data = await apiFetch<{
        config: NetBootConfig;
        http_base_url: string;
        bootloaders: BootloaderAssetInfo[];
        isos: Array<{ path: string; name: string; size: number }>;
        menu_preview: string;
      }>('/api/netboot');
      setCfg(data.config);
      setHttpBase(data.http_base_url);
      setBootloaders(data.bootloaders);
      setIsos(data.isos);
      setMenuPreview(data.menu_preview);
      setPreviewLabel('Master iPXE Menu (/netboot/boot.ipxe)');
      if (!bindEntryId && data.config.entries.length > 0) {
        setBindEntryId(data.config.entries[0].id);
      }
    } catch (e) {
      notify('err', (e as Error).message);
    }
  }, [notify, bindEntryId]);

  useEffect(() => {
    load();
  }, [load]);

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
    if (!editing || !editing.name.trim()) return;
    try {
      await apiFetch('/api/netboot/entries', {
        method: 'POST',
        body: JSON.stringify(editing),
      });
      notify('ok', `Saved NetBoot profile "${editing.name}"`);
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

  const applyPreset = (kind: 'ubuntu' | 'windows_pe' | 'alpine') => {
    if (kind === 'ubuntu') {
      setEditing({
        ...EMPTY_ENTRY,
        name: 'Ubuntu 24.04 Live / Installer',
        description: 'HTTP Casper live netboot (BIOS & UEFI)',
        os_type: 'linux_live_iso',
        kernel_path: 'netboot/images/ubuntu/casper/vmlinuz',
        initrd_path: 'netboot/images/ubuntu/casper/initrd',
        iso_path: 'isos/ubuntu-24.04-live-server-amd64.iso',
        kernel_args: 'ip=dhcp boot=casper cloud-config-url=/dev/null url=${iso_url} ---',
      });
    } else if (kind === 'windows_pe') {
      setEditing({
        ...EMPTY_ENTRY,
        name: 'Windows 11 Setup (wimboot HTTP)',
        description: 'Fast HTTP WinPE boot via wimboot with injected startnet.cmd & WebDAV setup',
        os_type: 'windows_pe_setup',
        wimboot_path: 'bootloaders/wimboot',
        bcd_path: 'netboot/images/win11/boot/bcd',
        boot_sdi_path: 'netboot/images/win11/boot/boot.sdi',
        boot_wim_path: 'netboot/images/win11/sources/boot.wim',
        install_share_path: 'netboot/images/win11',
        inject_winpe_script: true,
      });
    } else {
      setEditing({
        ...EMPTY_ENTRY,
        name: 'Alpine Linux NetBoot',
        description: 'Ultra-fast RAM-disk Linux environment',
        os_type: 'linux_kernel',
        kernel_path: 'netboot/images/alpine/vmlinuz-lts',
        initrd_path: 'netboot/images/alpine/initramfs-lts',
        kernel_args: 'modules=loop,squashfs,sd-mod,usb-storage ip=dhcp quiet',
      });
    }
  };

  if (!cfg) return <PageSkeleton title="Loading NetBoot Studio..." />;

  return (
    <div className="space-y-6">
      {/* Bootloader Asset Readiness */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5">
        <div className="flex flex-wrap items-center justify-between gap-3 mb-4">
          <div className="flex items-center gap-3">
            <div className="w-10 h-10 rounded-xl bg-amber-500/15 border border-amber-500/30 flex items-center justify-center text-amber-400">
              <Cpu className="w-5 h-5" />
            </div>
            <div>
              <h2 className="text-sm font-semibold text-white">
                PXE / iPXE & Windows wimboot Bootloader Assets
              </h2>
              <p className="text-xs text-slate-400">
                Fetch official open-source iPXE & wimboot binaries in one click or upload custom
                signed binaries
              </p>
            </div>
          </div>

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
              <Upload className="w-3.5 h-3.5" /> Upload Custom Binary
            </button>
          </div>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-5 gap-3">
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
                job={downloadJobs[b.filename] ? jobs.find((j) => j.id === downloadJobs[b.filename]) : undefined}
                pending={!!downloadJobs[b.filename]}
                onFetch={() => downloadAsset(b.filename)}
              />
            </div>
          ))}
        </div>
      </div>

      {/* ISO Auto-Importer (Linux ISO9660/Joliet & Windows UDF) */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-4">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Disc className="w-4 h-4 text-cyan-400" />
            <h3 className="text-sm font-semibold text-white">
              Universal ISO Auto-Importer (Windows UDF & Linux ISO9660)
            </h3>
          </div>
          <span className="text-xs text-slate-400">
            Upload `.iso` files in the File Servers tab, then inspect & import here
          </span>
        </div>

        {isos.length === 0 ? (
          <div className="p-4 rounded-xl bg-[#070b14] border border-slate-800/80 text-xs text-slate-400">
            No `.iso` files detected in your Shared Files storage yet. Drop a Windows 10/11 ISO or
            Linux ISO (Ubuntu, Debian, Fedora, Arch, Alpine) in the <strong>File Servers</strong>{' '}
            tab to extract boot images automatically with zero external tools.
          </div>
        ) : (
          <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-3 max-h-64 overflow-y-auto pr-1 netbork-scroll">
            {isos.map((iso) => (
              <div
                key={iso.path}
                className="p-3.5 rounded-xl bg-[#070b14] border border-slate-800 flex items-center justify-between gap-3"
              >
                <div className="min-w-0">
                  <div className="text-xs font-semibold text-white truncate">{iso.name}</div>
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
                Scanning <span className="font-mono text-white">{inspectingIso}</span> — reading the
                UDF / ISO9660 directory tree and locating boot files...
              </span>
            </div>
            <ProgressBar label="Scanning ISO" />
          </div>
        )}

        {inspection && (
          <div className="p-4 rounded-xl bg-cyan-950/20 border border-cyan-500/40 space-y-3 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <span className="font-semibold text-white">{inspection.res.filename}</span>
                <span className="ml-2 font-mono px-2 py-0.5 rounded bg-cyan-500/20 text-cyan-300 uppercase">
                  {inspection.res.detected_os}
                </span>
                <span className="ml-2 font-mono text-slate-400">
                  {inspection.res.format} · {inspection.res.file_count} files ·{' '}
                  {formatBytes(inspection.res.total_size)}
                </span>
              </div>
              <button
                onClick={() => setInspection(null)}
                className="text-slate-400 hover:text-white cursor-pointer"
              >
                Close
              </button>
            </div>
            <div className="grid grid-cols-2 md:grid-cols-3 gap-2 font-mono text-[11px] bg-[#070b14] p-3 rounded-lg border border-slate-800">
              {Object.entries(inspection.res.detected_boot_files).map(([k, v]) => (
                <div key={k}>
                  <span className="text-slate-500">{k}: </span>
                  <span className={v ? 'text-emerald-300' : 'text-slate-600'}>{v || 'none'}</span>
                </div>
              ))}
            </div>
            <div className="flex flex-wrap items-center justify-between gap-3">
              <label className="flex items-center gap-2 text-slate-300">
                <input
                  type="checkbox"
                  checked={extractFull}
                  disabled={importing}
                  onChange={(e) => setExtractFull(e.target.checked)}
                />
                Extract entire ISO tree (recommended for Windows Setup & Fedora/Arch HTTP repos)
              </label>
              <button
                disabled={importing}
                onClick={importIso}
                className="flex items-center gap-2 px-4 py-2 rounded-lg font-semibold bg-emerald-500 hover:bg-emerald-400 text-slate-950 cursor-pointer disabled:opacity-60 disabled:cursor-wait"
              >
                {importing && <Spinner className="w-4 h-4" />}
                {importing ? 'Extracting & Creating Profile...' : 'Import to NetBoot Menu'}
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

      {/* Boot Menu Entries + Editor */}
      <div className="grid grid-cols-1 lg:grid-cols-3 gap-5">
        <div className="lg:col-span-2 bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h3 className="text-sm font-semibold text-white">NetBoot Menu Profiles</h3>
              <p className="text-xs text-slate-400">
                Linux & Windows boot entries dynamically served at{' '}
                <span className="font-mono text-cyan-400">{httpBase}/netboot/boot.ipxe</span>
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              <button
                onClick={() => applyPreset('ubuntu')}
                className="px-2.5 py-1.5 rounded-lg text-[11px] font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
              >
                + Ubuntu Preset
              </button>
              <button
                onClick={() => applyPreset('windows_pe')}
                className="px-2.5 py-1.5 rounded-lg text-[11px] font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
              >
                + Windows 11 Preset
              </button>
              <button
                onClick={() => setEditing({ ...EMPTY_ENTRY })}
                className="flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
              >
                <Plus className="w-3.5 h-3.5" /> New Entry
              </button>
            </div>
          </div>

          <div className="space-y-2.5 max-h-[460px] overflow-y-auto pr-1 netbork-scroll">
            {cfg.entries.map((e) => {
              const isWin =
                e.os_type === 'windows_wimboot' || e.os_type === 'windows_pe_setup';
              const isLin = e.os_type === 'linux_kernel' || e.os_type === 'linux_live_iso';
              return (
                <div
                  key={e.id}
                  className="p-3.5 rounded-xl bg-[#070b14] border border-slate-800 flex items-center justify-between gap-3"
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
                      <div className="flex items-center gap-2">
                        <span className="text-sm font-semibold text-white truncate">{e.name}</span>
                        <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-slate-800 text-slate-300">
                          {e.os_type}
                        </span>
                        {!e.enabled && (
                          <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-rose-500/20 text-rose-300">
                            disabled
                          </span>
                        )}
                      </div>
                      <div className="text-xs text-slate-400 truncate mt-0.5">
                        {e.description || e.id}
                      </div>
                    </div>
                  </div>

                  <div className="flex items-center gap-1.5 shrink-0">
                    <button
                      onClick={() => previewEntry(e)}
                      title="Preview iPXE script"
                      className="p-1.5 rounded-lg hover:bg-slate-800 text-slate-400 hover:text-cyan-300 cursor-pointer"
                    >
                      <Code2 className="w-4 h-4" />
                    </button>
                    <button
                      onClick={() => setEditing({ ...e })}
                      title="Edit"
                      className="p-1.5 rounded-lg hover:bg-slate-800 text-slate-400 hover:text-white cursor-pointer"
                    >
                      <Edit3 className="w-4 h-4" />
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
            })}
          </div>

          {/* Entry Editor Panel */}
          {editing && (
            <div className="p-4 rounded-xl bg-slate-900/90 border border-cyan-500/40 space-y-3 text-xs">
              <div className="flex items-center justify-between">
                <span className="font-semibold text-sm text-cyan-300">
                  {editing.id ? `Edit Entry: ${editing.id}` : 'Create NetBoot Profile'}
                </span>
                <button
                  onClick={() => setEditing(null)}
                  className="text-slate-400 hover:text-white cursor-pointer"
                >
                  Cancel
                </button>
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <label className="space-y-1">
                  <span className="text-slate-400">Display Name</span>
                  <input
                    value={editing.name}
                    onChange={(e) => setEditing({ ...editing, name: e.target.value })}
                    className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Boot Type</span>
                  <select
                    value={editing.os_type}
                    onChange={(e) =>
                      setEditing({ ...editing, os_type: e.target.value as NetBootOsType })
                    }
                    className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                  >
                    <option value="linux_kernel">Linux Kernel + Initrd (HTTP)</option>
                    <option value="linux_live_iso">Linux Live ISO (Casper/Fetch/SAN)</option>
                    <option value="windows_pe_setup">
                      Windows 10/11/Server Setup (wimboot + WinPE Injection)
                    </option>
                    <option value="windows_wimboot">Windows PE / WIM Direct (wimboot)</option>
                    <option value="san_boot">SAN / iSCSI / HTTP ISO Boot</option>
                    <option value="custom_ipxe">Custom iPXE Script</option>
                    <option value="local_disk">Exit to Local Disk</option>
                  </select>
                </label>
              </div>

              {(editing.os_type === 'linux_kernel' || editing.os_type === 'linux_live_iso') && (
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 font-mono">
                  <label className="space-y-1">
                    <span className="text-slate-400">Kernel Path (relative to Shared Files)</span>
                    <input
                      value={editing.kernel_path}
                      onChange={(e) => setEditing({ ...editing, kernel_path: e.target.value })}
                      placeholder="netboot/images/ubuntu/casper/vmlinuz"
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-400">Initrd Path</span>
                    <input
                      value={editing.initrd_path}
                      onChange={(e) => setEditing({ ...editing, initrd_path: e.target.value })}
                      placeholder="netboot/images/ubuntu/casper/initrd"
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="sm:col-span-2 space-y-1">
                    <span className="text-slate-400">Kernel Cmdline Args (supports ${'{base}'} & ${'{iso_url}'})</span>
                    <input
                      value={editing.kernel_args}
                      onChange={(e) => setEditing({ ...editing, kernel_args: e.target.value })}
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  {editing.os_type === 'linux_live_iso' && (
                    <label className="sm:col-span-2 space-y-1">
                      <span className="text-slate-400">ISO Path (relative to Shared Files)</span>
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

              {(editing.os_type === 'windows_wimboot' ||
                editing.os_type === 'windows_pe_setup') && (
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 font-mono">
                  <label className="space-y-1">
                    <span className="text-slate-400">wimboot Binary Path</span>
                    <input
                      value={editing.wimboot_path}
                      onChange={(e) => setEditing({ ...editing, wimboot_path: e.target.value })}
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-400">boot.wim Path</span>
                    <input
                      value={editing.boot_wim_path}
                      onChange={(e) => setEditing({ ...editing, boot_wim_path: e.target.value })}
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-400">BCD Path</span>
                    <input
                      value={editing.bcd_path}
                      onChange={(e) => setEditing({ ...editing, bcd_path: e.target.value })}
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-400">boot.sdi Path</span>
                    <input
                      value={editing.boot_sdi_path}
                      onChange={(e) => setEditing({ ...editing, boot_sdi_path: e.target.value })}
                      className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                    />
                  </label>
                  {editing.os_type === 'windows_pe_setup' && (
                    <>
                      <label className="sm:col-span-2 space-y-1">
                        <span className="text-slate-400">
                          Extracted Windows Install Source Path (WebDAV/HTTP)
                        </span>
                        <input
                          value={editing.install_share_path}
                          onChange={(e) =>
                            setEditing({ ...editing, install_share_path: e.target.value })
                          }
                          className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                        />
                      </label>
                      <label className="sm:col-span-2 space-y-1">
                        <span className="text-slate-400">
                          SMB Install Share (UNC) — optional. Leave empty to download install.wim over
                          NetBork FTP onto a staging partition (FTP server must be enabled)
                        </span>
                        <input
                          value={editing.smb_share ?? ''}
                          onChange={(e) => setEditing({ ...editing, smb_share: e.target.value })}
                          placeholder="\\192.168.1.10\win10  (share of the extracted ISO folder)"
                          className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                        />
                      </label>
                      <label className="space-y-1">
                        <span className="text-slate-400">SMB User (optional)</span>
                        <input
                          value={editing.smb_user ?? ''}
                          onChange={(e) => setEditing({ ...editing, smb_user: e.target.value })}
                          placeholder="SERVER\installer"
                          className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                        />
                      </label>
                      <label className="space-y-1">
                        <span className="text-slate-400">
                          SMB Password (served in startnet.cmd — use a read-only account)
                        </span>
                        <input
                          type="password"
                          value={editing.smb_password ?? ''}
                          onChange={(e) => setEditing({ ...editing, smb_password: e.target.value })}
                          className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white"
                        />
                      </label>
                      <label className="sm:col-span-2 flex items-center gap-2 font-sans text-slate-300">
                        <input
                          type="checkbox"
                          checked={editing.inject_winpe_script}
                          onChange={(e) =>
                            setEditing({ ...editing, inject_winpe_script: e.target.checked })
                          }
                        />
                        Inject dynamic winpeshl.ini + startnet.cmd into WinPE RAM disk automatically
                      </label>
                      <UnattendWizard
                        value={editing.unattend ?? defaultUnattend()}
                        onChange={(u) => setEditing({ ...editing, unattend: u })}
                        entryId={cfg.entries.some((x) => x.id === editing.id) ? editing.id : ''}
                        rawOverride={editing.autounattend_xml}
                        smbShare={editing.smb_share ?? ''}
                      />
                      <details
                        className="sm:col-span-2 font-sans text-slate-300"
                        open={editing.autounattend_xml.trim() !== ''}
                      >
                        <summary className="cursor-pointer text-slate-400 hover:text-white">
                          Advanced: raw autounattend.xml override
                        </summary>
                        <label className="block space-y-1 mt-2">
                          <span className="text-slate-400">
                            Paste a complete answer file to use verbatim. It beats both the form above
                            and the ISO's own autounattend.xml. Leave empty to use those.
                          </span>
                          <textarea
                            rows={4}
                            value={editing.autounattend_xml}
                            onChange={(e) =>
                              setEditing({ ...editing, autounattend_xml: e.target.value })
                            }
                            placeholder="<!-- Optional Windows Unattended Answer File XML -->"
                            className="w-full bg-[#070b14] border border-slate-700 rounded-lg p-2.5 font-mono text-slate-200"
                          />
                        </label>
                      </details>
                    </>
                  )}
                </div>
              )}

              {editing.os_type === 'san_boot' && (
                <label className="block space-y-1 font-mono">
                  <span className="text-slate-400">SAN / iSCSI / HTTP URL</span>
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
                  <span className="text-slate-400">Custom iPXE Script</span>
                  <textarea
                    rows={5}
                    value={editing.custom_script}
                    onChange={(e) => setEditing({ ...editing, custom_script: e.target.value })}
                    className="w-full bg-[#070b14] border border-slate-700 rounded-lg p-2.5 text-slate-200"
                  />
                </label>
              )}

              <div className="flex items-center justify-between pt-2">
                <label className="flex items-center gap-2 text-slate-300">
                  <input
                    type="checkbox"
                    checked={editing.enabled}
                    onChange={(e) => setEditing({ ...editing, enabled: e.target.checked })}
                  />
                  Show in boot menu
                </label>
                <button
                  onClick={saveEntry}
                  className="flex items-center gap-1.5 px-4 py-2 rounded-lg font-semibold bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
                >
                  <Save className="w-3.5 h-3.5" /> Save Profile
                </button>
              </div>
            </div>
          )}
        </div>

        {/* Right Column: Live iPXE Script Inspector + MAC Auto-Boot Pinning */}
        <div className="space-y-5">
          <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3">
            <div className="flex items-center justify-between">
              <span className="text-xs font-semibold text-white truncate">{previewLabel}</span>
              <button
                onClick={load}
                className="text-[11px] text-cyan-400 hover:underline shrink-0 cursor-pointer"
              >
                Master Menu
              </button>
            </div>
            <pre className="h-64 overflow-auto bg-[#070b14] border border-slate-800 rounded-xl p-3 font-mono text-[11px] text-emerald-300 whitespace-pre">
              {menuPreview}
            </pre>
          </div>

          <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3 text-xs">
            <h3 className="text-sm font-semibold text-white">MAC Auto-Boot Pinning</h3>
            <p className="text-slate-400">
              Bypass the boot menu and automatically boot specific hosts directly into an OS
              profile.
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
                  className="px-3 py-1.5 rounded-lg bg-cyan-500 text-slate-950 font-semibold cursor-pointer"
                >
                  Pin
                </button>
              </div>
            </div>

            {cfg.mac_bindings.length > 0 && (
              <div className="space-y-1.5 pt-2 max-h-64 overflow-y-auto pr-1 netbork-scroll">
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

      {/* Menu Settings */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5">
        <div className="flex items-center justify-between mb-4">
          <h3 className="text-sm font-semibold text-white">PXE Bootfile & Menu Options</h3>
          <button
            onClick={() => saveGlobalNetBoot()}
            className="flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-medium bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
          >
            <Save className="w-3.5 h-3.5" /> Save NetBoot Options
          </button>
        </div>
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
        </div>
        <label className="mt-4 inline-flex items-center gap-2 text-xs text-slate-300">
          <input
            type="checkbox"
            checked={cfg.uefi_http_boot_enabled}
            onChange={(e) => setCfg({ ...cfg, uefi_http_boot_enabled: e.target.checked })}
          />
          Enable Native UEFI HTTP Boot (skip TFTP completely on modern UEFI firmware!)
        </label>
      </div>
    </div>
  );
}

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
          <ProgressBar value={job ? jobFraction(job) : null} size="sm" label={`Downloading ${asset.filename}`} />
          {job && <ProgressStats done={job.done_bytes} total={job.total_bytes} rate={job.rate_bps} />}
        </div>
      ) : (
        asset.installed &&
        asset.size_bytes != null && (
          <div className="text-[10px] font-mono text-emerald-400/90">Ready · {formatBytes(asset.size_bytes)}</div>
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
