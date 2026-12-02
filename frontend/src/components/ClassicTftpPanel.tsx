import { useCallback, useEffect, useRef, useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  FileCode2,
  FolderOpen,
  Plus,
  RefreshCw,
  Save,
  Sliders,
  Sparkles,
  Terminal,
  Trash2,
  Upload,
  XCircle,
} from 'lucide-react';
import { apiFetch } from '../api/client';
import { Spinner } from './Loaders';
import { useTasks } from '../tasks';
import type {
  AppConfig,
  ClassicTftpBootfileStatus,
  ClassicTftpStatus,
  NetBootConfig,
  OverviewResponse,
} from '../types';

interface Props {
  cfg: NetBootConfig;
  setCfg: (next: NetBootConfig) => void;
  status: ClassicTftpStatus | null;
  httpBase: string;
  overview: OverviewResponse | null;
  onSaveConfig: (nextCfg?: NetBootConfig) => Promise<void>;
  onReload: () => Promise<void>;
  onRefreshOverview: () => void;
  notify: (kind: 'ok' | 'err', text: string) => void;
}

export default function ClassicTftpPanel({
  cfg,
  setCfg,
  status,
  httpBase,
  overview,
  onSaveConfig,
  onReload,
  onRefreshOverview,
  notify,
}: Props) {
  const { startUpload } = useTasks();
  const [advancedOpen, setAdvancedOpen] = useState(
    () =>
      Boolean(
        cfg.classic_pxelinux_configfile?.trim() ||
          cfg.classic_pxelinux_pathprefix?.trim() ||
          (cfg.classic_pxelinux_reboottime && cfg.classic_pxelinux_reboottime > 0)
      )
  );
  const [savingPort, setSavingPort] = useState(false);

  // pxelinux.cfg editor state
  const [cfgFile, setCfgFile] = useState('default');
  const [cfgFilter, setCfgFilter] = useState('');
  const [cfgContent, setCfgContent] = useState('');
  const [cfgTemplate, setCfgTemplate] = useState('');
  const [cfgExists, setCfgExists] = useState(false);
  const [cfgFiles, setCfgFiles] = useState<string[]>([]);
  const [cfgTotalFiles, setCfgTotalFiles] = useState(0);
  const [loadingCfg, setLoadingCfg] = useState(false);
  const [savingCfg, setSavingCfg] = useState(false);

  // TFTP quick upload
  const [uploadingTftp, setUploadingTftp] = useState(false);
  const [dragging, setDragging] = useState(false);
  const tftpUploadRef = useRef<HTMLInputElement>(null);

  const loadPxelinuxCfg = useCallback(
    async (filename: string, query?: string) => {
      setLoadingCfg(true);
      try {
        const qs = new URLSearchParams({ file: filename, limit: '200' });
        if (query && query.trim()) qs.set('q', query.trim());
        const res = await apiFetch<{
          file: string;
          exists: boolean;
          content: string;
          template: string;
          files: string[];
          total_files?: number;
        }>(`/api/netboot/tftp/pxelinux-cfg?${qs.toString()}`);
        setCfgFile(res.file);
        setCfgExists(res.exists);
        setCfgContent(res.content);
        setCfgTemplate(res.template);
        setCfgFiles(res.files);
        setCfgTotalFiles(res.total_files ?? res.files.length);
      } catch (e) {
        notify('err', (e as Error).message);
      } finally {
        setLoadingCfg(false);
      }
    },
    [notify]
  );

  useEffect(() => {
    loadPxelinuxCfg('default');
  }, [loadPxelinuxCfg]);

  // Debounced server-side filter across thousands of pxelinux.cfg/* files without reloading editor text
  useEffect(() => {
    const t = window.setTimeout(async () => {
      try {
        const qs = new URLSearchParams({ file: cfgFile, limit: '200' });
        if (cfgFilter.trim()) qs.set('q', cfgFilter.trim());
        const res = await apiFetch<{ files: string[]; total_files?: number }>(
          `/api/netboot/tftp/pxelinux-cfg?${qs.toString()}`
        );
        setCfgFiles(res.files);
        setCfgTotalFiles(res.total_files ?? res.files.length);
      } catch {
        // ignore transient filter error
      }
    }, 200);
    return () => window.clearTimeout(t);
  }, [cfgFilter, cfgFile]);

  const savePxelinuxCfg = async () => {
    if (!cfgFile.trim()) return;
    setSavingCfg(true);
    try {
      await apiFetch('/api/netboot/tftp/pxelinux-cfg', {
        method: 'PUT',
        body: JSON.stringify({ file: cfgFile.trim(), content: cfgContent }),
      });
      notify('ok', `Saved pxelinux.cfg/${cfgFile.trim()}`);
      await loadPxelinuxCfg(cfgFile.trim(), cfgFilter);
      await onReload();
    } catch (e) {
      notify('err', (e as Error).message);
    } finally {
      setSavingCfg(false);
    }
  };

  const deletePxelinuxCfg = async () => {
    if (!cfgExists || !confirm(`Delete pxelinux.cfg/${cfgFile}?`)) return;
    try {
      await apiFetch(`/api/netboot/tftp/pxelinux-cfg?file=${encodeURIComponent(cfgFile)}`, {
        method: 'DELETE',
      });
      notify('ok', `Deleted pxelinux.cfg/${cfgFile}`);
      await loadPxelinuxCfg('default', cfgFilter);
      await onReload();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const openFilteredOrNewCfg = () => {
    const name = cfgFilter.trim();
    if (!name) return;
    loadPxelinuxCfg(name, cfgFilter);
  };

  const uploadToTftpRoot = async (files: FileList | File[]) => {
    const arr = Array.from(files);
    if (arr.length === 0) return;
    setUploadingTftp(true);
    const fd = new FormData();
    arr.forEach((f) => fd.append('files', f, f.name));
    const label = arr.length === 1 ? `TFTP upload ${arr[0].name}` : `TFTP upload ${arr.length} files`;
    try {
      await startUpload(label, '/api/files/upload?scope=tftp&path=', fd);
      notify('ok', `Uploaded ${arr.length} file(s) to TFTP root`);
      await onReload();
    } catch (e) {
      if ((e as Error).name !== 'AbortError') notify('err', (e as Error).message);
    } finally {
      setUploadingTftp(false);
    }
  };

  const switchTftpToPort69 = async () => {
    setSavingPort(true);
    try {
      const fullCfg = await apiFetch<AppConfig>('/api/config');
      const next: AppConfig = { ...fullCfg, tftp: { ...fullCfg.tftp, port: 69 } };
      await apiFetch('/api/config', { method: 'PUT', body: JSON.stringify(next) });
      const tftpRunning = overview?.services.find((s) => s.id === 'tftp')?.state === 'running';
      if (tftpRunning) {
        await apiFetch('/api/services/tftp/restart', { method: 'POST' });
      }
      notify('ok', 'TFTP server set to standard PXE UDP port 69');
      await onReload();
      onRefreshOverview();
    } catch (e) {
      notify('err', (e as Error).message);
    } finally {
      setSavingPort(false);
    }
  };

  const applyClassicPreset = (preset: 'lpxelinux' | 'pxelinux' | 'grub2') => {
    if (preset === 'lpxelinux') {
      setCfg({
        ...cfg,
        classic_bios_bootfile: 'lpxelinux.0',
        classic_uefi_x64_bootfile: 'syslinux.efi',
      });
    } else if (preset === 'pxelinux') {
      setCfg({
        ...cfg,
        classic_bios_bootfile: 'pxelinux.0',
        classic_uefi_x64_bootfile: 'syslinux.efi',
      });
    } else {
      setCfg({
        ...cfg,
        classic_bios_bootfile: 'grub/i386-pc/core.0',
        classic_uefi_x64_bootfile: 'grubx64.efi',
        classic_uefi_arm64_bootfile: 'grubaa64.efi',
      });
    }
  };

  const usesPxelinux =
    cfg.classic_bios_bootfile.toLowerCase().includes('pxelinux') ||
    cfg.classic_uefi_x64_bootfile.toLowerCase().includes('syslinux');

  return (
    <div className="space-y-5">
      {/* TFTP Port 69 Reminder Banner */}
      {status && !status.tftp_port_standard && (
        <div className="p-4 rounded-2xl bg-amber-500/10 border border-amber-500/35 flex flex-wrap items-center justify-between gap-3 text-xs">
          <div className="flex items-start gap-2.5 text-amber-200">
            <AlertTriangle className="w-4 h-4 text-amber-400 shrink-0 mt-0.5" />
            <div>
              <span className="font-semibold text-white">
                TFTP is currently on UDP port {status.tftp_port}
              </span>{' '}
              — standard PXE firmware always connects to <code className="font-mono">UDP 69</code>.
              Run NetBork as Administrator/root and switch TFTP to port 69 for real PXE clients.
            </div>
          </div>
          <button
            type="button"
            disabled={savingPort}
            onClick={switchTftpToPort69}
            className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg font-semibold bg-amber-400 hover:bg-amber-300 text-slate-950 cursor-pointer disabled:opacity-60 shrink-0"
          >
            {savingPort && <Spinner className="w-3.5 h-3.5" />}
            Set TFTP to Port 69
          </button>
        </div>
      )}

      {/* DHCP Advertised Bootfiles & Readiness */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <div className="w-9 h-9 rounded-xl bg-amber-500/15 border border-amber-500/30 flex items-center justify-center text-amber-400 shrink-0">
              <Terminal className="w-4 h-4" />
            </div>
            <div>
              <h3 className="text-sm font-semibold text-white">
                DHCP Bootfiles (Advertised Directly over TFTP)
              </h3>
              <p className="text-xs text-slate-400">
                Clients receive Option 66/67 + <code className="font-mono">siaddr</code> and fetch
                everything (<code className="font-mono">ldlinux.c32</code>,{' '}
                <code className="font-mono">pxelinux.cfg/*</code>,{' '}
                <code className="font-mono">vmlinuz</code>,{' '}
                <code className="font-mono">initrd</code>) straight from your TFTP root — even on
                QEMU / VirtualBox iPXE ROMs.
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            <button
              type="button"
              onClick={() => applyClassicPreset('lpxelinux')}
              className="px-2.5 py-1.5 rounded-lg text-[11px] font-mono bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
            >
              lpxelinux.0
            </button>
            <button
              type="button"
              onClick={() => applyClassicPreset('pxelinux')}
              className="px-2.5 py-1.5 rounded-lg text-[11px] font-mono bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
            >
              pxelinux.0
            </button>
            <button
              type="button"
              onClick={() => applyClassicPreset('grub2')}
              className="px-2.5 py-1.5 rounded-lg text-[11px] font-mono bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
            >
              GRUB2
            </button>
            <button
              type="button"
              onClick={() => onSaveConfig()}
              className="flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
            >
              <Save className="w-3.5 h-3.5" /> Save Settings
            </button>
          </div>
        </div>

        {/* Per-Arch Bootfile Inputs */}
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-3.5 text-xs">
          <BootfileInput
            label="BIOS x86 (Arch 0)"
            placeholder="lpxelinux.0"
            value={cfg.classic_bios_bootfile}
            onChange={(v) => setCfg({ ...cfg, classic_bios_bootfile: v })}
            status={status?.bios}
          />
          <BootfileInput
            label="UEFI x64 (Arch 7 / 9)"
            placeholder="syslinux.efi or grubx64.efi"
            value={cfg.classic_uefi_x64_bootfile}
            onChange={(v) => setCfg({ ...cfg, classic_uefi_x64_bootfile: v })}
            status={status?.uefi_x64}
          />
          <BootfileInput
            label="UEFI IA32 (Arch 6, optional)"
            placeholder="syslinux-ia32.efi"
            value={cfg.classic_uefi_ia32_bootfile}
            onChange={(v) => setCfg({ ...cfg, classic_uefi_ia32_bootfile: v })}
            status={status?.uefi_ia32}
          />
          <BootfileInput
            label="UEFI ARM64 (Arch 11, optional)"
            placeholder="grubaa64.efi"
            value={cfg.classic_uefi_arm64_bootfile}
            onChange={(v) => setCfg({ ...cfg, classic_uefi_arm64_bootfile: v })}
            status={status?.uefi_arm64}
          />
        </div>

        {/* Live Readiness Strip */}
        {status && (
          <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 px-3.5 py-2.5 rounded-xl bg-[#070b14] border border-slate-800 text-[11px] font-mono">
            <span className="text-slate-400">
              TFTP Root: <span className="text-cyan-300">{status.tftp_root}</span>
            </span>
            {usesPxelinux && (
              <span
                className={`inline-flex items-center gap-1 ${
                  status.ldlinux_c32_found ? 'text-emerald-300' : 'text-amber-300'
                }`}
                title="SYSLINUX 6.x requires ldlinux.c32 alongside pxelinux.0 / lpxelinux.0"
              >
                {status.ldlinux_c32_found ? (
                  <CheckCircle2 className="w-3.5 h-3.5" />
                ) : (
                  <AlertTriangle className="w-3.5 h-3.5" />
                )}
                ldlinux.c32 {status.ldlinux_c32_found ? 'ready' : 'missing (needed for SYSLINUX 6.x)'}
              </span>
            )}
            <span
              className={`inline-flex items-center gap-1 ${
                status.pxelinux_cfg_default_exists ? 'text-emerald-300' : 'text-slate-400'
              }`}
            >
              {status.pxelinux_cfg_default_exists ? (
                <CheckCircle2 className="w-3.5 h-3.5" />
              ) : (
                <XCircle className="w-3.5 h-3.5 text-slate-600" />
              )}
              pxelinux.cfg/default {status.pxelinux_cfg_default_exists ? 'present' : 'not created yet'}
            </span>
          </div>
        )}

        {/* Collapsible Optional RFC 5071 PXELINUX DHCP Options */}
        <div className="rounded-xl border border-slate-800/80 bg-[#090f1d] overflow-hidden">
          <button
            type="button"
            onClick={() => setAdvancedOpen((v) => !v)}
            className="w-full px-4 py-2.5 flex items-center justify-between text-xs text-slate-300 hover:text-white cursor-pointer"
          >
            <span className="flex items-center gap-2 font-medium">
              <Sliders className="w-3.5 h-3.5 text-slate-400" />
              Optional RFC 5071 PXELINUX DHCP Options (Options 208, 209, 210, 211)
            </span>
            <span className="flex items-center gap-1 text-[11px] text-slate-400">
              {advancedOpen ? <ChevronDown className="w-3.5 h-3.5" /> : <ChevronRight className="w-3.5 h-3.5" />}
              {advancedOpen ? 'Hide' : 'Configure'}
            </span>
          </button>

          {advancedOpen && (
            <div className="px-4 pb-4 pt-2 border-t border-slate-800/70 space-y-3 text-xs">
              <p className="text-[11px] text-slate-400">
                Leave empty for standard PXELINUX behavior (auto-searches{' '}
                <code className="font-mono">pxelinux.cfg/&lt;uuid|mac|ip|default&gt;</code> over TFTP).
                When any field below is set, NetBork automatically includes RFC 5071 magic Option 208.
              </p>
              <div className="grid grid-cols-1 md:grid-cols-3 gap-3 font-mono">
                <label className="space-y-1">
                  <span className="font-sans text-[11px] text-slate-300">
                    Config File (Option 209)
                  </span>
                  <input
                    value={cfg.classic_pxelinux_configfile}
                    onChange={(e) =>
                      setCfg({ ...cfg, classic_pxelinux_configfile: e.target.value })
                    }
                    placeholder="pxelinux.cfg/default"
                    className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-1.5 text-white"
                  />
                </label>
                <label className="space-y-1">
                  <span className="font-sans text-[11px] text-slate-300">
                    Path Prefix (Option 210 — supports ${'{http_base}'} &amp; ${'{server_ip}'})
                  </span>
                  <input
                    value={cfg.classic_pxelinux_pathprefix}
                    onChange={(e) =>
                      setCfg({ ...cfg, classic_pxelinux_pathprefix: e.target.value })
                    }
                    placeholder="${http_base}/pxe/"
                    className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-1.5 text-white"
                  />
                </label>
                <label className="space-y-1">
                  <span className="font-sans text-[11px] text-slate-300">
                    Reboot Timeout (Option 211, sec)
                  </span>
                  <input
                    type="number"
                    min={0}
                    value={cfg.classic_pxelinux_reboottime ?? ''}
                    onChange={(e) => {
                      const raw = e.target.value.trim();
                      setCfg({
                        ...cfg,
                        classic_pxelinux_reboottime: raw === '' ? null : Math.max(0, Number(raw)),
                      });
                    }}
                    placeholder="optional"
                    className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-1.5 text-white"
                  />
                </label>
              </div>
            </div>
          )}
        </div>
      </div>

      {/* Main Split: pxelinux.cfg Editor + TFTP Root Quick Upload & Files */}
      <div className="grid grid-cols-1 lg:grid-cols-3 gap-5">
        {/* pxelinux.cfg Editor */}
        <div className="lg:col-span-2 bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <FileCode2 className="w-4 h-4 text-cyan-400" />
              <div>
                <h3 className="text-sm font-semibold text-white">
                  pxelinux.cfg Editor
                </h3>
                <p className="text-xs text-slate-400">
                  Editing{' '}
                  <span className="font-mono text-cyan-300">
                    {status?.tftp_root || 'netbork-data/tftp'}/pxelinux.cfg/{cfgFile}
                  </span>
                  {!cfgExists && (
                    <span className="ml-2 text-[10px] font-mono px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-300">
                      new file
                    </span>
                  )}
                </p>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-1.5">
              <button
                type="button"
                onClick={() => setCfgContent(cfgTemplate)}
                className="flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
              >
                <Sparkles className="w-3.5 h-3.5 text-amber-400" /> Load Starter Template
              </button>
              {cfgExists && (
                <button
                  type="button"
                  onClick={deletePxelinuxCfg}
                  className="p-1.5 rounded-lg bg-slate-800 hover:bg-rose-500/20 text-slate-400 hover:text-rose-300 cursor-pointer"
                  title={`Delete pxelinux.cfg/${cfgFile}`}
                >
                  <Trash2 className="w-3.5 h-3.5" />
                </button>
              )}
              <button
                type="button"
                disabled={savingCfg}
                onClick={savePxelinuxCfg}
                className="flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-emerald-500 hover:bg-emerald-400 text-slate-950 cursor-pointer disabled:opacity-60"
              >
                {savingCfg ? <Spinner className="w-3.5 h-3.5" /> : <Save className="w-3.5 h-3.5" />}
                Save pxelinux.cfg/{cfgFile}
              </button>
            </div>
          </div>

          {/* Compact Dropdown + Filter / Open-or-Create bar (scales cleanly to thousands of files) */}
          <div className="flex flex-wrap items-center gap-2 text-xs">
            <div className="flex items-center gap-2 flex-1 min-w-[220px]">
              <select
                aria-label="Select pxelinux.cfg file"
                value={cfgFile}
                onChange={(e) => loadPxelinuxCfg(e.target.value, cfgFilter)}
                className="flex-1 bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-1.5 font-mono text-xs text-white focus:outline-none focus:border-cyan-500/70"
              >
                {Array.from(new Set([cfgFile, 'default', ...cfgFiles])).map((f) => (
                  <option key={f} value={f}>
                    pxelinux.cfg/{f}
                  </option>
                ))}
              </select>
              <span className="text-[11px] font-mono text-slate-400 whitespace-nowrap">
                {cfgTotalFiles.toLocaleString()} {cfgTotalFiles === 1 ? 'file' : 'files'}
                {cfgFiles.length < cfgTotalFiles ? ` (showing ${cfgFiles.length})` : ''}
              </span>
            </div>

            <div className="flex items-center gap-1.5">
              <input
                value={cfgFilter}
                onChange={(e) => setCfgFilter(e.target.value)}
                onKeyDown={(e) => e.key === 'Enter' && openFilteredOrNewCfg()}
                placeholder="Filter or open 01-aa-bb-..."
                className="w-48 bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-1.5 font-mono text-xs text-white focus:outline-none focus:border-cyan-500/70"
              />
              <button
                type="button"
                onClick={openFilteredOrNewCfg}
                disabled={!cfgFilter.trim()}
                title="Open or create per-MAC / per-IP pxelinux.cfg file"
                className="flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer disabled:opacity-40"
              >
                <Plus className="w-3.5 h-3.5" /> Open
              </button>
            </div>
          </div>

          <textarea
            rows={14}
            spellCheck={false}
            disabled={loadingCfg}
            value={cfgContent}
            onChange={(e) => setCfgContent(e.target.value)}
            placeholder={`Click "Load Starter Template" or paste your pxelinux.cfg/${cfgFile} here...`}
            className="w-full bg-[#070b14] border border-slate-800 rounded-xl p-3.5 font-mono text-xs text-emerald-300 leading-relaxed focus:outline-none focus:border-cyan-500/60 netbork-scroll"
          />
          <div className="text-[11px] text-slate-500">
            Tip: With <code className="font-mono text-slate-300">lpxelinux.0</code>, you can mix
            TFTP paths (<code className="font-mono">vmlinuz</code>) and fast HTTP URLs served by
            NetBork (<code className="font-mono text-cyan-400">{httpBase}/...</code>). Changes take
            effect on the very next boot.
          </div>
        </div>

        {/* TFTP Root Quick Upload & Directory Listing */}
        <div
          onDragOver={(e) => {
            e.preventDefault();
            setDragging(true);
          }}
          onDragLeave={() => setDragging(false)}
          onDrop={(e) => {
            e.preventDefault();
            setDragging(false);
            uploadToTftpRoot(e.dataTransfer.files);
          }}
          className={`bg-[#0c1322] border rounded-2xl p-5 flex flex-col justify-between gap-4 transition ${
            dragging ? 'border-cyan-400 bg-cyan-950/20' : 'border-slate-800/80'
          }`}
        >
          <div className="space-y-3">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <FolderOpen className="w-4 h-4 text-amber-400" />
                <h3 className="text-sm font-semibold text-white">
                  TFTP Root Files
                  {status && status.tftp_entry_count > 0 && (
                    <span className="ml-1.5 text-[11px] font-mono font-normal text-slate-400">
                      ({status.tftp_entry_count.toLocaleString()})
                    </span>
                  )}
                </h3>
              </div>
              <button
                type="button"
                onClick={onReload}
                className="p-1.5 rounded-lg bg-slate-800 hover:bg-slate-700 text-slate-300 cursor-pointer"
                title="Refresh TFTP root"
              >
                <RefreshCw className="w-3.5 h-3.5" />
              </button>
            </div>

            <p className="text-xs text-slate-400">
              Drop <code className="font-mono text-slate-300">lpxelinux.0</code>,{' '}
              <code className="font-mono text-slate-300">ldlinux.c32</code>,{' '}
              <code className="font-mono text-slate-300">menu.c32</code>,{' '}
              <code className="font-mono text-slate-300">vmlinuz</code>, or{' '}
              <code className="font-mono text-slate-300">initrd</code> anywhere in this card, or
              manage subfolders under <strong>File Servers → TFTP Root</strong>.
            </p>

            <input
              ref={tftpUploadRef}
              type="file"
              multiple
              className="hidden"
              onChange={(e) => {
                if (e.target.files) uploadToTftpRoot(e.target.files);
                e.target.value = '';
              }}
            />
            <button
              type="button"
              disabled={uploadingTftp}
              onClick={() => tftpUploadRef.current?.click()}
              className="w-full flex items-center justify-center gap-1.5 px-3 py-2 rounded-xl text-xs font-semibold bg-cyan-500/15 hover:bg-cyan-500/25 text-cyan-200 border border-cyan-500/30 cursor-pointer disabled:opacity-60"
            >
              {uploadingTftp ? <Spinner className="w-3.5 h-3.5" /> : <Upload className="w-3.5 h-3.5" />}
              {uploadingTftp ? 'Uploading...' : 'Upload to TFTP Root'}
            </button>

            <div className="bg-[#070b14] border border-slate-800 rounded-xl p-3 max-h-72 overflow-y-auto netbork-scroll">
              {!status || status.tftp_entries.length === 0 ? (
                <div className="py-6 text-center text-xs text-slate-500">
                  TFTP root is empty. Drag &amp; drop your PXELINUX files here.
                </div>
              ) : (
                <ul className="space-y-1 font-mono text-[11px]">
                  {status.tftp_entries.map((entry) => {
                    const isDir = entry.endsWith('/');
                    const isActiveBootfile =
                      entry === cfg.classic_bios_bootfile ||
                      entry === cfg.classic_uefi_x64_bootfile ||
                      entry === cfg.classic_uefi_ia32_bootfile ||
                      entry === cfg.classic_uefi_arm64_bootfile;
                    return (
                      <li
                        key={entry}
                        className="flex items-center justify-between gap-2 px-2 py-1 rounded-md hover:bg-slate-900/70"
                      >
                        <span
                          className={`truncate ${
                            isDir
                              ? 'text-amber-300'
                              : isActiveBootfile
                                ? 'text-emerald-300 font-semibold'
                                : 'text-slate-300'
                          }`}
                        >
                          {entry}
                        </span>
                        {isActiveBootfile && (
                          <span className="text-[9px] px-1.5 py-0.5 rounded bg-emerald-500/15 text-emerald-300 shrink-0">
                            bootfile
                          </span>
                        )}
                      </li>
                    );
                  })}
                  {status.tftp_entry_count > status.tftp_entries.length && (
                    <li className="text-center text-[10px] text-slate-500 pt-1.5 border-t border-slate-800/70">
                      Showing first {status.tftp_entries.length} of{' '}
                      {status.tftp_entry_count.toLocaleString()} items — use File Servers for full
                      search
                    </li>
                  )}
                </ul>
              )}
            </div>
          </div>

          <div className="text-[11px] text-slate-500 border-t border-slate-800/70 pt-3">
            Tip: You can also point <strong>Settings → TFTP Root Directory</strong> to an existing
            Linux TFTP folder on disk.
          </div>
        </div>
      </div>
    </div>
  );
}

function BootfileInput({
  label,
  placeholder,
  value,
  onChange,
  status,
}: {
  label: string;
  placeholder: string;
  value: string;
  onChange: (next: string) => void;
  status?: ClassicTftpBootfileStatus;
}) {
  const trimmed = value.trim();
  const matchesStatus = status && status.filename === trimmed;
  return (
    <label className="space-y-1.5 block">
      <div className="flex items-center justify-between gap-2">
        <span className="text-slate-400">{label}</span>
        {trimmed && matchesStatus && (
          <span
            className={`inline-flex items-center gap-1 text-[10px] font-mono ${
              status.found ? 'text-emerald-400' : 'text-amber-400'
            }`}
          >
            {status.found ? (
              <>
                <CheckCircle2 className="w-3 h-3" /> {status.location}
              </>
            ) : (
              <>
                <XCircle className="w-3 h-3" /> missing
              </>
            )}
          </span>
        )}
      </div>
      <input
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white focus:outline-none focus:border-cyan-500/70"
      />
    </label>
  );
}
