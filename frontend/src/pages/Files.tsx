import { memo, useCallback, useEffect, useRef, useState } from 'react';
import {
  ChevronRight,
  Copy,
  Download,
  File,
  Folder,
  FolderPlus,
  HardDrive,
  RefreshCw,
  Save,
  Trash2,
  Upload,
} from 'lucide-react';
import { apiFetch, formatBytes } from '../api/client';
import VirtualTable from '../components/VirtualTable';
import { ProgressBar, ProgressStats, Spinner } from '../components/Loaders';
import { useTasks } from '../tasks';
import type { AppConfig, FileEntryDto, OverviewResponse } from '../types';

interface Props {
  overview: OverviewResponse | null;
  onRefresh: () => void;
  notify: (kind: 'ok' | 'err', text: string) => void;
}

const FilesPage = memo(function FilesPage({ overview, onRefresh, notify }: Props) {
  const [scope, setScope] = useState<'files' | 'tftp' | 'bootloaders'>('files');
  const [cwd, setCwd] = useState('');
  const [items, setItems] = useState<FileEntryDto[]>([]);
  const [rootDir, setRootDir] = useState('');
  const { uploads, startUpload } = useTasks();
  const [myUploads, setMyUploads] = useState<string[]>([]); // labels started from this page
  const [dragging, setDragging] = useState(false);
  const activeUploads = uploads.filter((u) => u.state === 'running' && myUploads.includes(u.label));
  const uploading = activeUploads.length > 0;
  const [newFolderName, setNewFolderName] = useState('');
  const [showNewFolder, setShowNewFolder] = useState(false);
  const [config, setConfig] = useState<AppConfig | null>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);

  const loadFiles = useCallback(async () => {
    try {
      const data = await apiFetch<{
        items: FileEntryDto[];
        root_dir: string;
      }>(`/api/files?scope=${scope}&path=${encodeURIComponent(cwd)}`);
      setItems(data.items);
      setRootDir(data.root_dir);
    } catch (e) {
      notify('err', (e as Error).message);
    }
  }, [scope, cwd, notify]);

  const loadConfig = useCallback(async () => {
    try {
      const cfg = await apiFetch<AppConfig>('/api/config');
      setConfig(cfg);
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    loadFiles();
  }, [loadFiles]);

  useEffect(() => {
    loadConfig();
  }, [loadConfig]);

  const uploadFileList = async (files: FileList | File[]) => {
    const arr = Array.from(files);
    if (arr.length === 0) return;
    const label =
      arr.length === 1
        ? `Upload ${arr[0].name}`
        : `Upload ${arr.length} files (${formatBytes(arr.reduce((a, f) => a + f.size, 0))})`;
    setMyUploads((l) => [...l, label]);
    try {
      const fd = new FormData();
      arr.forEach((f) => fd.append('files', f, f.name));
      await startUpload(label, `/api/files/upload?scope=${scope}&path=${encodeURIComponent(cwd)}`, fd);
      notify('ok', `Uploaded ${arr.length} file(s)`);
      loadFiles();
    } catch (e) {
      if ((e as Error).name !== 'AbortError') notify('err', (e as Error).message);
    } finally {
      setMyUploads((l) => l.filter((x) => x !== label));
    }
  };

  const createFolder = async () => {
    if (!newFolderName.trim()) return;
    const target = cwd ? `${cwd}/${newFolderName.trim()}` : newFolderName.trim();
    try {
      await apiFetch('/api/files/mkdir', {
        method: 'POST',
        body: JSON.stringify({ scope, path: target }),
      });
      setNewFolderName('');
      setShowNewFolder(false);
      notify('ok', `Created folder '${newFolderName.trim()}'`);
      loadFiles();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const removeItem = async (item: FileEntryDto) => {
    if (!confirm(`Delete ${item.is_dir ? 'folder' : 'file'} "${item.name}"?`)) return;
    try {
      await apiFetch(
        `/api/files?scope=${scope}&path=${encodeURIComponent(item.path)}`,
        { method: 'DELETE' }
      );
      notify('ok', `Deleted ${item.name}`);
      loadFiles();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const copyText = (text: string, label: string) => {
    navigator.clipboard.writeText(text);
    notify('ok', `Copied ${label}`);
  };

  const saveFileServerConfig = async () => {
    if (!config) return;
    try {
      await apiFetch('/api/config', {
        method: 'PUT',
        body: JSON.stringify(config),
      });
      // Restart running file services so port/root changes apply
      for (const svc of ['http_files', 'ftp', 'tftp']) {
        const running = overview?.services.find((s) => s.id === svc)?.state === 'running';
        if (running) {
          await apiFetch(`/api/services/${svc}/restart`, { method: 'POST' });
        }
      }
      notify('ok', 'File server settings saved & applied');
      onRefresh();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const crumbs = cwd ? cwd.split('/').filter(Boolean) : [];
  const httpBase = overview?.http_base_url || 'http://127.0.0.1:8000';
  const ip = overview?.advertise_ip || '127.0.0.1';

  return (
    <div className="space-y-6">
      {/* Mount / Connect Cheatsheet */}
      <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
        <MountCard
          title="HTTP & WebDAV Drive"
          badge="RFC 4918"
          cmd={`net use Z: ${httpBase}`}
          note="Windows / macOS Finder (Cmd+K) / Linux davfs2"
          onCopy={() => copyText(`net use Z: ${httpBase}`, 'WebDAV mount command')}
        />
        <MountCard
          title="FTP Server"
          badge="RFC 959 + MLSD"
          cmd={`ftp://${ip}:${config?.ftp.port ?? 2121}/`}
          note={config?.ftp.allow_anonymous ? 'Anonymous enabled · PASV + Resume' : 'Auth enabled'}
          onCopy={() => copyText(`ftp://${ip}:${config?.ftp.port ?? 2121}/`, 'FTP URL')}
        />
        <MountCard
          title="High-Speed TFTP"
          badge="Windowed RFC 7440"
          cmd={`tftp -i ${ip} GET ipxe.efi`}
          note={`Port ${config?.tftp.port ?? 6969} · blksize ${config?.tftp.max_blksize ?? 1468} · win ${config?.tftp.max_windowsize ?? 16}`}
          onCopy={() => copyText(`${ip}:${config?.tftp.port ?? 6969}`, 'TFTP address')}
        />
      </div>

      {/* File Explorer */}
      <div
        onDragOver={(e) => {
          e.preventDefault();
          setDragging(true);
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={(e) => {
          e.preventDefault();
          setDragging(false);
          uploadFileList(e.dataTransfer.files);
        }}
        className={`bg-[#0c1322] border rounded-2xl p-5 transition ${
          dragging ? 'border-cyan-400 bg-cyan-950/20' : 'border-slate-800/80'
        }`}
      >
        {/* Explorer Header */}
        <div className="flex flex-wrap items-center justify-between gap-3 mb-4">
          <div className="flex items-center gap-1.5 bg-[#070b14] p-1 rounded-xl border border-slate-800">
            {(
              [
                ['files', 'Shared Files (HTTP/DAV/FTP)'],
                ['tftp', 'TFTP Root'],
                ['bootloaders', 'Bootloaders'],
              ] as const
            ).map(([s, label]) => (
              <button
                key={s}
                onClick={() => {
                  setScope(s);
                  setCwd('');
                }}
                className={`px-3 py-1.5 rounded-lg text-xs font-medium transition cursor-pointer ${
                  scope === s
                    ? 'bg-cyan-500/20 text-cyan-200 border border-cyan-500/30'
                    : 'text-slate-400 hover:text-slate-200'
                }`}
              >
                {label}
              </button>
            ))}
          </div>

          <div className="flex items-center gap-2">
            <input
              ref={fileInputRef}
              type="file"
              multiple
              className="hidden"
              onChange={(e) => e.target.files && uploadFileList(e.target.files)}
            />
            <button
              onClick={() => fileInputRef.current?.click()}
              disabled={uploading}
              className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer disabled:opacity-50"
            >
              {uploading ? <Spinner className="w-3.5 h-3.5" /> : <Upload className="w-3.5 h-3.5" />}{' '}
              {uploading ? 'Uploading...' : 'Upload Files'}
            </button>
            <button
              onClick={() => setShowNewFolder((v) => !v)}
              className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
            >
              <FolderPlus className="w-3.5 h-3.5" /> New Folder
            </button>
            <button
              onClick={loadFiles}
              className="p-1.5 rounded-lg bg-slate-800 hover:bg-slate-700 text-slate-300 cursor-pointer"
            >
              <RefreshCw className="w-3.5 h-3.5" />
            </button>
          </div>
        </div>

        {/* Breadcrumb */}
        <div className="flex items-center justify-between text-xs font-mono bg-[#070b14] border border-slate-800/80 rounded-xl px-3.5 py-2 mb-3">
          <div className="flex items-center gap-1 flex-wrap">
            <button
              onClick={() => setCwd('')}
              className="text-cyan-400 hover:underline cursor-pointer"
            >
              /{scope}
            </button>
            {crumbs.map((seg, i) => {
              const pathUpTo = crumbs.slice(0, i + 1).join('/');
              return (
                <span key={pathUpTo} className="flex items-center gap-1">
                  <ChevronRight className="w-3 h-3 text-slate-600" />
                  <button
                    onClick={() => setCwd(pathUpTo)}
                    className="text-slate-200 hover:text-cyan-300 cursor-pointer"
                  >
                    {seg}
                  </button>
                </span>
              );
            })}
          </div>
          <span className="text-slate-500 hidden md:inline truncate max-w-xs">{rootDir}</span>
        </div>

        {showNewFolder && (
          <div className="flex items-center gap-2 mb-3">
            <input
              value={newFolderName}
              onChange={(e) => setNewFolderName(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && createFolder()}
              placeholder="Folder name (e.g. isos)"
              className="flex-1 bg-[#070b14] border border-slate-700 rounded-lg px-3 py-1.5 text-sm text-white focus:outline-none focus:border-cyan-500"
            />
            <button
              onClick={createFolder}
              className="px-3.5 py-1.5 rounded-lg text-xs font-medium bg-emerald-500/20 text-emerald-300 border border-emerald-500/40 cursor-pointer"
            >
              Create
            </button>
          </div>
        )}

        {/* Inline progress for uploads started on this page (also mirrored in the task tray) */}
        {activeUploads.map((u) => (
          <div
            key={u.id}
            className="nb-fade-up mb-3 p-3 rounded-xl bg-violet-950/20 border border-violet-500/30 space-y-1.5"
          >
            <div className="flex items-center justify-between gap-2 text-xs">
              <span className="flex items-center gap-2 text-violet-200 font-medium truncate">
                <Spinner className="w-3.5 h-3.5" /> {u.label}
              </span>
              <span className="flex items-center gap-2 shrink-0">
                {u.total > 0 && (
                  <span className="font-mono tabular-nums text-violet-200">
                    {Math.floor((u.loaded / u.total) * 100)}%
                  </span>
                )}
                {u.cancel && (
                  <button
                    onClick={u.cancel}
                    className="text-[11px] px-2 py-0.5 rounded-md bg-rose-500/15 text-rose-300 border border-rose-500/30 hover:bg-rose-500/25 cursor-pointer"
                  >
                    Cancel
                  </button>
                )}
              </span>
            </div>
            <ProgressBar value={u.total > 0 ? u.loaded / u.total : null} tone="violet" label={u.label} />
            <ProgressStats done={u.loaded} total={u.total} rate={u.rate_bps} />
          </div>
        ))}

        {/* Virtualized File Table (handles 10,000+ files smoothly) */}
        <VirtualTable
          items={items}
          getRowKey={(item) => item.path}
          rowHeight={42}
          height={440}
          tableClassName=""
          searchPlaceholder="Filter files and folders in current directory..."
          filterFn={(item, q) =>
            item.name.toLowerCase().includes(q) || item.mime.toLowerCase().includes(q)
          }
          emptyMessage="Empty directory — drag & drop files or ISOs anywhere here to upload"
          stickyTopRow={
            cwd ? (
              <tr
                onClick={() => setCwd(crumbs.slice(0, -1).join('/'))}
                className="hover:bg-slate-800/40 cursor-pointer"
              >
                <td className="py-2.5 px-3 font-mono text-cyan-400" colSpan={4}>
                  .. (Up one level)
                </td>
              </tr>
            ) : undefined
          }
          columns={[
            {
              key: 'name',
              header: 'Name',
              render: (item) =>
                item.is_dir ? (
                  <button
                    onClick={() => setCwd(item.path)}
                    className="flex items-center gap-2 text-cyan-300 hover:underline font-medium cursor-pointer"
                  >
                    <Folder className="w-4 h-4 text-amber-400 shrink-0" />
                    {item.name}
                  </button>
                ) : (
                  <div className="flex items-center gap-2 text-slate-200">
                    <File className="w-4 h-4 text-slate-400 shrink-0" />
                    <span className="truncate max-w-md">{item.name}</span>
                  </div>
                ),
            },
            {
              key: 'size',
              header: 'Size',
              className: 'font-mono text-slate-400 whitespace-nowrap',
              render: (item) => (item.is_dir ? '—' : formatBytes(item.size)),
            },
            {
              key: 'modified',
              header: 'Modified',
              className: 'font-mono text-slate-500 whitespace-nowrap',
              render: (item) => new Date(item.modified).toLocaleString(),
            },
            {
              key: 'actions',
              header: 'Actions',
              headerClassName: 'text-right',
              className: 'text-right whitespace-nowrap',
              render: (item) => {
                const directUrl =
                  scope === 'bootloaders'
                    ? `${httpBase}/bootloaders/${item.path}`
                    : `${httpBase}/${item.path}`;
                return (
                  <div className="inline-flex items-center gap-1.5">
                    {!item.is_dir && scope !== 'tftp' && (
                      <button
                        onClick={() => copyText(directUrl, 'HTTP URL')}
                        title="Copy HTTP URL"
                        className="p-1.5 rounded-lg hover:bg-slate-700 text-slate-400 hover:text-cyan-300 cursor-pointer"
                      >
                        <Copy className="w-3.5 h-3.5" />
                      </button>
                    )}
                    {!item.is_dir && (
                      <a
                        href={`/api/files/download?scope=${scope}&path=${encodeURIComponent(item.path)}`}
                        title="Download"
                        className="p-1.5 rounded-lg hover:bg-slate-700 text-slate-400 hover:text-emerald-300"
                      >
                        <Download className="w-3.5 h-3.5" />
                      </a>
                    )}
                    <button
                      onClick={() => removeItem(item)}
                      title="Delete"
                      className="p-1.5 rounded-lg hover:bg-rose-500/20 text-slate-400 hover:text-rose-300 cursor-pointer"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                  </div>
                );
              },
            },
          ]}
        />
      </div>

      {/* Multi-Protocol File Server Configuration */}
      {config && (
        <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5">
          <div className="flex items-center justify-between mb-4">
            <div className="flex items-center gap-2">
              <HardDrive className="w-4 h-4 text-cyan-400" />
              <h2 className="text-sm font-semibold text-white">File Server Protocol Tuning</h2>
            </div>
            <button
              onClick={saveFileServerConfig}
              className="flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-medium bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
            >
              <Save className="w-3.5 h-3.5" /> Save & Apply
            </button>
          </div>

          <div className="grid grid-cols-1 md:grid-cols-3 gap-4 text-xs">
            {/* HTTP/WebDAV */}
            <div className="p-4 rounded-xl bg-[#070b14] border border-slate-800 space-y-3">
              <div className="font-semibold text-cyan-300">HTTP / HTTPS / WebDAV</div>
              <div className="grid grid-cols-2 gap-2">
                <label className="space-y-1">
                  <span className="text-slate-400">HTTP Port</span>
                  <input
                    type="number"
                    value={config.http_files.port}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        http_files: { ...config.http_files, port: Number(e.target.value) },
                      })
                    }
                    className="w-full bg-slate-900 border border-slate-700 rounded-lg px-2.5 py-1.5 font-mono text-white"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">HTTPS Port</span>
                  <input
                    type="number"
                    value={config.http_files.tls_port}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        http_files: { ...config.http_files, tls_port: Number(e.target.value) },
                      })
                    }
                    className="w-full bg-slate-900 border border-slate-700 rounded-lg px-2.5 py-1.5 font-mono text-white"
                  />
                </label>
              </div>
              <label className="flex items-center gap-2 text-slate-300">
                <input
                  type="checkbox"
                  checked={config.http_files.enable_webdav}
                  onChange={(e) =>
                    setConfig({
                      ...config,
                      http_files: { ...config.http_files, enable_webdav: e.target.checked },
                    })
                  }
                />
                Enable WebDAV (network drive mount)
              </label>
              <label className="flex items-center gap-2 text-slate-300">
                <input
                  type="checkbox"
                  checked={config.http_files.read_only}
                  onChange={(e) =>
                    setConfig({
                      ...config,
                      http_files: { ...config.http_files, read_only: e.target.checked },
                    })
                  }
                />
                Read-only mode
              </label>
            </div>

            {/* FTP */}
            <div className="p-4 rounded-xl bg-[#070b14] border border-slate-800 space-y-3">
              <div className="font-semibold text-emerald-300">FTP Server</div>
              <div className="grid grid-cols-2 gap-2">
                <label className="space-y-1">
                  <span className="text-slate-400">FTP Port</span>
                  <input
                    type="number"
                    value={config.ftp.port}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        ftp: { ...config.ftp, port: Number(e.target.value) },
                      })
                    }
                    className="w-full bg-slate-900 border border-slate-700 rounded-lg px-2.5 py-1.5 font-mono text-white"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">PASV IP</span>
                  <input
                    value={config.ftp.pasv_advertise_ip}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        ftp: { ...config.ftp, pasv_advertise_ip: e.target.value },
                      })
                    }
                    className="w-full bg-slate-900 border border-slate-700 rounded-lg px-2.5 py-1.5 font-mono text-white"
                  />
                </label>
              </div>
              <label className="flex items-center gap-2 text-slate-300">
                <input
                  type="checkbox"
                  checked={config.ftp.allow_anonymous}
                  onChange={(e) =>
                    setConfig({
                      ...config,
                      ftp: { ...config.ftp, allow_anonymous: e.target.checked },
                    })
                  }
                />
                Allow anonymous login
              </label>
              <label className="flex items-center gap-2 text-slate-300">
                <input
                  type="checkbox"
                  checked={config.ftp.read_only}
                  onChange={(e) =>
                    setConfig({
                      ...config,
                      ftp: { ...config.ftp, read_only: e.target.checked },
                    })
                  }
                />
                Read-only mode
              </label>
            </div>

            {/* TFTP */}
            <div className="p-4 rounded-xl bg-[#070b14] border border-slate-800 space-y-3">
              <div className="font-semibold text-amber-300">TFTP Server (PXE)</div>
              <div className="grid grid-cols-3 gap-2">
                <label className="space-y-1">
                  <span className="text-slate-400">UDP Port</span>
                  <input
                    type="number"
                    value={config.tftp.port}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        tftp: { ...config.tftp, port: Number(e.target.value) },
                      })
                    }
                    className="w-full bg-slate-900 border border-slate-700 rounded-lg px-2 py-1.5 font-mono text-white"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Blksize</span>
                  <input
                    type="number"
                    value={config.tftp.max_blksize}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        tftp: { ...config.tftp, max_blksize: Number(e.target.value) },
                      })
                    }
                    className="w-full bg-slate-900 border border-slate-700 rounded-lg px-2 py-1.5 font-mono text-white"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Window</span>
                  <input
                    type="number"
                    value={config.tftp.max_windowsize}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        tftp: { ...config.tftp, max_windowsize: Number(e.target.value) },
                      })
                    }
                    className="w-full bg-slate-900 border border-slate-700 rounded-lg px-2 py-1.5 font-mono text-white"
                  />
                </label>
              </div>
              <label className="flex items-center gap-2 text-slate-300">
                <input
                  type="checkbox"
                  checked={config.tftp.allow_write}
                  onChange={(e) =>
                    setConfig({
                      ...config,
                      tftp: { ...config.tftp, allow_write: e.target.checked },
                    })
                  }
                />
                Allow TFTP uploads (WRQ)
              </label>
              <div className="text-[11px] text-slate-500">
                Tip: Standard PXE uses UDP port 69 (run as Admin/root for port 69).
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
});

export default FilesPage;

function MountCard({
  title,
  badge,
  cmd,
  note,
  onCopy,
}: {
  title: string;
  badge: string;
  cmd: string;
  note: string;
  onCopy: () => void;
}) {
  return (
    <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-4 space-y-2.5">
      <div className="flex items-center justify-between">
        <span className="text-xs font-semibold text-white">{title}</span>
        <span className="text-[10px] font-mono px-2 py-0.5 rounded-full bg-cyan-500/15 text-cyan-300 border border-cyan-500/30">
          {badge}
        </span>
      </div>
      <div className="flex items-center justify-between gap-2 bg-[#070b14] border border-slate-800 rounded-lg px-3 py-2 font-mono text-xs text-cyan-300">
        <span className="truncate">{cmd}</span>
        <button onClick={onCopy} className="text-slate-400 hover:text-white shrink-0 cursor-pointer">
          <Copy className="w-3.5 h-3.5" />
        </button>
      </div>
      <div className="text-[11px] text-slate-500">{note}</div>
    </div>
  );
}
