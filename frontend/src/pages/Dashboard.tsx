import { useState } from 'react';
import {
  Activity,
  AlertTriangle,
  ArrowDownLeft,
  ArrowUpRight,
  Copy,
  Globe,
  HardDrive,
  Network,
  Play,
  RefreshCw,
  Server,
  Square,
  Terminal,
} from 'lucide-react';
import { apiFetch, formatBps, formatBytes } from '../api/client';
import type { ThroughputPoint } from '../App';
import type {
  ActiveTransfer,
  MetricsSnapshot,
  OverviewResponse,
  ServiceStatus,
  TelemetryEvent,
} from '../types';
import { ProgressBar, ProgressStats, Spinner } from '../components/Loaders';

/** Max transfers rendered individually; the rest are summarised (keeps 500-client storms smooth). */
const MAX_TRANSFER_ROWS = 40;

interface Props {
  overview: OverviewResponse | null;
  transfers: ActiveTransfer[];
  metrics: MetricsSnapshot | null;
  events: TelemetryEvent[];
  history: ThroughputPoint[];
  onRefresh: () => void;
  notify: (kind: 'ok' | 'err', text: string) => void;
}

export default function DashboardPage({
  overview,
  transfers,
  metrics,
  events,
  history,
  onRefresh,
  notify,
}: Props) {
  const [busySvc, setBusySvc] = useState<string | null>(null);
  const [svcFilter, setSvcFilter] = useState<string>('all');

  const controlService = async (id: string, action: 'start' | 'stop' | 'restart') => {
    setBusySvc(`${id}:${action}`);
    try {
      await apiFetch(`/api/services/${id}/${action}`, { method: 'POST' });
      notify('ok', `Service ${id} ${action} requested`);
      onRefresh();
    } catch (e) {
      notify('err', (e as Error).message);
    } finally {
      setBusySvc(null);
    }
  };

  const services = overview?.services ?? [];
  const filteredEvents =
    svcFilter === 'all' ? events : events.filter((e) => e.service === svcFilter);

  const dnsHitRate =
    metrics && metrics.dns_queries > 0
      ? Math.round((metrics.dns_cache_hits / metrics.dns_queries) * 100)
      : 0;

  return (
    <div className="space-y-6">
      {/* Top KPI Cards */}
      <div className="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-4">
        <KpiCard
          title="Live Throughput"
          value={metrics ? formatBps(metrics.tx_bps + metrics.rx_bps) : '0 B/s'}
          sub={
            metrics
              ? `TX ${formatBytes(metrics.bytes_tx)} · RX ${formatBytes(metrics.bytes_rx)}`
              : 'Idle'
          }
          icon={Activity}
          accent="cyan"
        />
        <KpiCard
          title="File Transfers"
          value={
            metrics
              ? `${metrics.http_requests + metrics.webdav_requests + metrics.tftp_transfers}`
              : '0'
          }
          sub={
            metrics
              ? `HTTP ${metrics.http_requests} · DAV ${metrics.webdav_requests} · TFTP ${metrics.tftp_transfers} · FTP ${metrics.ftp_active_sessions} sess`
              : ''
          }
          icon={Server}
          accent="emerald"
        />
        <KpiCard
          title="DNS Queries"
          value={metrics ? `${metrics.dns_queries}` : '0'}
          sub={
            metrics
              ? `${dnsHitRate}% cache hit · ${metrics.dns_blocked} blocked`
              : ''
          }
          icon={Globe}
          accent="violet"
        />
        <KpiCard
          title="DHCP & NetBoot"
          value={metrics ? `${metrics.dhcp_active_leases} leases` : '0 leases'}
          sub={
            metrics
              ? `${metrics.dhcp_packets} DHCP pkts · ${metrics.netboot_boots} PXE/iPXE boots`
              : ''
          }
          icon={HardDrive}
          accent="amber"
        />
      </div>

      {/* Live Throughput Chart + Quick Endpoints */}
      <div className="grid grid-cols-1 lg:grid-cols-3 gap-5">
        <div className="lg:col-span-2 bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5">
          <div className="flex items-center justify-between mb-4">
            <div>
              <h2 className="text-sm font-semibold text-white">Real-Time Bandwidth Telemetry</h2>
              <p className="text-xs text-slate-400">
                1-second streaming TX / RX across HTTP, WebDAV, FTP & TFTP
              </p>
            </div>
            <div className="flex items-center gap-4 text-xs font-mono">
              <span className="flex items-center gap-1.5 text-emerald-400">
                <ArrowUpRight className="w-3.5 h-3.5" />
                TX {metrics ? formatBps(metrics.tx_bps) : '0 B/s'}
              </span>
              <span className="flex items-center gap-1.5 text-cyan-400">
                <ArrowDownLeft className="w-3.5 h-3.5" />
                RX {metrics ? formatBps(metrics.rx_bps) : '0 B/s'}
              </span>
            </div>
          </div>
          <ThroughputChart points={history} />
        </div>

        <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 flex flex-col justify-between">
          <div>
            <h2 className="text-sm font-semibold text-white mb-1">Active Endpoints</h2>
            <p className="text-xs text-slate-400 mb-4">Quick LAN coordinates for clients</p>
            <div className="space-y-2.5 text-xs font-mono">
              <EndpointRow
                label="HTTP / WebDAV"
                value={overview?.http_base_url || 'http://127.0.0.1:8000'}
                onCopy={(v) => {
                  navigator.clipboard.writeText(v);
                  notify('ok', 'Copied HTTP / WebDAV URL');
                }}
              />
              <EndpointRow
                label="FTP"
                value={`ftp://${overview?.advertise_ip || '127.0.0.1'}:${overview?.ports?.ftp ?? 2121}`}
                onCopy={(v) => {
                  navigator.clipboard.writeText(v);
                  notify('ok', 'Copied FTP URL');
                }}
              />
              <EndpointRow
                label="TFTP"
                value={`${overview?.advertise_ip || '127.0.0.1'}:${overview?.ports?.tftp ?? 6969}`}
                onCopy={(v) => {
                  navigator.clipboard.writeText(v);
                  notify('ok', 'Copied TFTP endpoint');
                }}
              />
              <EndpointRow
                label="DNS"
                value={`${overview?.advertise_ip || '127.0.0.1'}:${overview?.ports?.dns ?? 5353}`}
                onCopy={(v) => {
                  navigator.clipboard.writeText(v);
                  notify('ok', 'Copied DNS endpoint');
                }}
              />
              <EndpointRow
                label="iPXE Menu"
                value={`${overview?.http_base_url || ''}/netboot/boot.ipxe`}
                onCopy={(v) => {
                  navigator.clipboard.writeText(v);
                  notify('ok', 'Copied iPXE Menu URL');
                }}
              />
            </div>
          </div>
          <div className="mt-4 pt-3 border-t border-slate-800/80 flex items-center justify-between text-xs text-slate-400">
            <span className="flex items-center gap-1.5">
              <Network className="w-3.5 h-3.5 text-cyan-400" />
              {overview?.interfaces.filter((i) => i.is_ipv4 && !i.is_loopback).length ?? 0} LAN
              interfaces detected
            </span>
            <button
              onClick={onRefresh}
              className="text-cyan-400 hover:text-cyan-300 flex items-center gap-1 cursor-pointer"
            >
              <RefreshCw className="w-3 h-3" /> Sync
            </button>
          </div>
        </div>
      </div>

      {/* Service Control Matrix */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5">
        <div className="flex items-center justify-between mb-4">
          <div>
            <h2 className="text-sm font-semibold text-white">Protocol Service Matrix</h2>
            <p className="text-xs text-slate-400">
              Start, stop, or hot-restart any protocol daemon independently without interrupting
              other services
            </p>
          </div>
        </div>
        <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-3.5">
          {services.map((svc) => (
            <ServiceCard
              key={svc.id}
              svc={svc}
              busy={busySvc?.startsWith(`${svc.id}:`) ?? false}
              onAction={controlService}
            />
          ))}
        </div>
      </div>

      {/* Active Transfers + Live Event Stream */}
      <div className="grid grid-cols-1 lg:grid-cols-3 gap-5">
        <TransfersPanel transfers={transfers} />

        <div className="lg:col-span-2 bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5">
          <div className="flex flex-wrap items-center justify-between gap-2 mb-3">
            <div className="flex items-center gap-2">
              <Terminal className="w-4 h-4 text-cyan-400" />
              <h2 className="text-sm font-semibold text-white">Live Event Telemetry</h2>
            </div>
            <div className="flex items-center gap-1.5 text-xs">
              {['all', 'http_files', 'ftp', 'tftp', 'dns', 'dhcp', 'proxy_dhcp', 'netboot'].map(
                (f) => (
                  <button
                    key={f}
                    onClick={() => setSvcFilter(f)}
                    className={`px-2 py-0.5 rounded-md font-mono cursor-pointer transition ${
                      svcFilter === f
                        ? 'bg-cyan-500/20 text-cyan-300 border border-cyan-500/40'
                        : 'text-slate-400 hover:bg-slate-800'
                    }`}
                  >
                    {f}
                  </button>
                )
              )}
            </div>
          </div>

          <div className="h-64 overflow-y-auto bg-[#070b14] border border-slate-800/90 rounded-xl p-3 font-mono text-xs space-y-1.5">
            {filteredEvents.length === 0 ? (
              <div className="text-slate-600 text-center py-8">Waiting for network events...</div>
            ) : (
              filteredEvents.map((ev) => (
                <div key={ev.id} className="flex items-start gap-2.5 leading-relaxed">
                  <span className="text-slate-600 shrink-0">
                    {new Date(ev.timestamp).toLocaleTimeString()}
                  </span>
                  <span
                    className={`shrink-0 px-1.5 rounded text-[10px] uppercase font-semibold ${
                      ev.level === 'error'
                        ? 'bg-rose-500/20 text-rose-300'
                        : ev.level === 'warn'
                        ? 'bg-amber-500/20 text-amber-300'
                        : 'bg-cyan-500/15 text-cyan-300'
                    }`}
                  >
                    {ev.service}
                  </span>
                  {ev.client && <span className="text-slate-400 shrink-0">[{ev.client}]</span>}
                  <span className="text-slate-200 break-all">{ev.message}</span>
                </div>
              ))
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

function KpiCard({
  title,
  value,
  sub,
  icon: Icon,
  accent,
}: {
  title: string;
  value: string;
  sub: string;
  icon: typeof Activity;
  accent: 'cyan' | 'emerald' | 'violet' | 'amber';
}) {
  const styles = {
    cyan: 'text-cyan-400 bg-cyan-500/10 border-cyan-500/20',
    emerald: 'text-emerald-400 bg-emerald-500/10 border-emerald-500/20',
    violet: 'text-violet-400 bg-violet-500/10 border-violet-500/20',
    amber: 'text-amber-400 bg-amber-500/10 border-amber-500/20',
  }[accent];

  return (
    <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-4">
      <div className="flex items-center justify-between mb-3">
        <span className="text-xs font-medium text-slate-400">{title}</span>
        <div className={`w-8 h-8 rounded-lg border flex items-center justify-center ${styles}`}>
          <Icon className="w-4 h-4" />
        </div>
      </div>
      <div className="text-2xl font-bold text-white tracking-tight font-mono">{value}</div>
      <div className="text-[11px] text-slate-400 mt-1 truncate">{sub}</div>
    </div>
  );
}

function EndpointRow({
  label,
  value,
  onCopy,
}: {
  label: string;
  value: string;
  onCopy: (val: string) => void;
}) {
  return (
    <div className="flex items-center justify-between gap-2 bg-[#070b14] border border-slate-800/80 rounded-lg px-3 py-2 group">
      <span className="text-slate-500 shrink-0">{label}</span>
      <div className="flex items-center gap-1.5 min-w-0">
        <span className="text-cyan-300 truncate select-all">{value}</span>
        <button
          onClick={() => onCopy(value)}
          title={`Copy ${label}`}
          className="text-slate-600 hover:text-cyan-300 shrink-0 cursor-pointer transition-colors"
        >
          <Copy className="w-3 h-3" />
        </button>
      </div>
    </div>
  );
}

function ServiceCard({
  svc,
  busy,
  onAction,
}: {
  svc: ServiceStatus;
  busy: boolean;
  onAction: (id: string, action: 'start' | 'stop' | 'restart') => void;
}) {
  const badge = {
    running: 'bg-emerald-500/15 text-emerald-300 border-emerald-500/30',
    starting: 'bg-amber-500/15 text-amber-300 border-amber-500/30',
    stopped: 'bg-slate-800 text-slate-400 border-slate-700',
    error: 'bg-rose-500/15 text-rose-300 border-rose-500/30',
  }[svc.state];

  return (
    <div className="bg-[#090f1d] border border-slate-800/90 rounded-xl p-4 flex flex-col justify-between gap-3">
      <div>
        <div className="flex items-center justify-between gap-2">
          <div className="font-semibold text-sm text-white truncate">{svc.name}</div>
          <span
            className={`text-[10px] font-mono uppercase px-2 py-0.5 rounded-full border shrink-0 ${badge}`}
          >
            {svc.state}
          </span>
        </div>
        <div className="text-xs font-mono text-slate-400 mt-1.5 break-words">
          {svc.bind_addr ? `Bound: ${svc.bind_addr}` : 'Not listening'}
        </div>
        {svc.last_error && (
          <div className="mt-2 p-2 rounded-lg bg-rose-950/50 border border-rose-500/30 text-[11px] text-rose-200 flex items-start gap-1.5">
            <AlertTriangle className="w-3.5 h-3.5 text-rose-400 shrink-0 mt-0.5" />
            <span className="break-words">{svc.last_error}</span>
          </div>
        )}
      </div>

      <div className="flex items-center gap-2 pt-2 border-t border-slate-800/70">
        {svc.state === 'running' ? (
          <>
            <button
              disabled={busy}
              onClick={() => onAction(svc.id, 'restart')}
              className="flex-1 flex items-center justify-center gap-1.5 py-1.5 rounded-lg text-xs font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 transition cursor-pointer disabled:opacity-50"
            >
              {busy ? <Spinner className="w-3.5 h-3.5" /> : <RefreshCw className="w-3.5 h-3.5" />} Restart
            </button>
            <button
              disabled={busy}
              onClick={() => onAction(svc.id, 'stop')}
              className="flex-1 flex items-center justify-center gap-1.5 py-1.5 rounded-lg text-xs font-medium bg-rose-500/15 hover:bg-rose-500/25 text-rose-300 border border-rose-500/30 transition cursor-pointer disabled:opacity-50"
            >
              {busy ? <Spinner className="w-3.5 h-3.5" /> : <Square className="w-3 h-3" />} Stop
            </button>
          </>
        ) : (
          <button
            disabled={busy}
            onClick={() => onAction(svc.id, 'start')}
            className="w-full flex items-center justify-center gap-1.5 py-1.5 rounded-lg text-xs font-medium bg-cyan-500/20 hover:bg-cyan-500/30 text-cyan-200 border border-cyan-500/30 transition cursor-pointer disabled:opacity-50"
          >
            {busy ? <Spinner className="w-3.5 h-3.5" /> : <Play className="w-3.5 h-3.5" />}{' '}
            {busy ? 'Starting...' : 'Start Service'}
          </button>
        )}
      </div>
    </div>
  );
}

function ThroughputChart({ points }: { points: ThroughputPoint[] }) {
  const width = 640;
  const height = 148;
  const maxVal = Math.max(
    1024,
    ...points.map((p) => Math.max(p.tx, p.rx))
  );

  const buildPath = (key: 'tx' | 'rx') => {
    if (points.length < 2) return '';
    return points
      .map((p, idx) => {
        const x = (idx / Math.max(1, points.length - 1)) * width;
        const y = height - (p[key] / maxVal) * (height - 16) - 8;
        return `${idx === 0 ? 'M' : 'L'} ${x.toFixed(1)} ${y.toFixed(1)}`;
      })
      .join(' ');
  };

  return (
    <div className="bg-[#070b14] border border-slate-800/80 rounded-xl p-3">
      <svg viewBox={`0 0 ${width} ${height}`} className="w-full h-36 overflow-visible">
        <defs>
          <linearGradient id="txGrad" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="#34d399" stopOpacity="0.3" />
            <stop offset="100%" stopColor="#34d399" stopOpacity="0.0" />
          </linearGradient>
        </defs>
        {[0.25, 0.5, 0.75].map((g) => (
          <line
            key={g}
            x1="0"
            x2={width}
            y1={height * g}
            y2={height * g}
            stroke="#1e293b"
            strokeDasharray="3 4"
            strokeWidth="1"
          />
        ))}
        {points.length >= 2 && (
          <>
            <path
              d={`${buildPath('tx')} L ${width} ${height} L 0 ${height} Z`}
              fill="url(#txGrad)"
            />
            <path d={buildPath('tx')} fill="none" stroke="#34d399" strokeWidth="2.2" />
            <path d={buildPath('rx')} fill="none" stroke="#22d3ee" strokeWidth="2" />
          </>
        )}
      </svg>
      <div className="flex justify-between text-[10px] font-mono text-slate-500 mt-1">
        <span>60s window</span>
        <span>Peak scale: {formatBps(maxVal)}</span>
        <span>Live</span>
      </div>
    </div>
  );
}

/** Live transfer list: per-client progress bars with throughput & ETA, pushed every second. */
function TransfersPanel({ transfers }: { transfers: ActiveTransfer[] }) {
  const sorted = [...transfers].sort((a, b) => {
    const fa = a.total_bytes ? a.bytes_transferred / a.total_bytes : 0;
    const fb = b.total_bytes ? b.bytes_transferred / b.total_bytes : 0;
    return fb - fa;
  });
  const shown = sorted.slice(0, MAX_TRANSFER_ROWS);
  const hidden = sorted.length - shown.length;
  const totalBytes = transfers.reduce((acc, t) => acc + (t.total_bytes ?? 0), 0);
  const doneBytes = transfers.reduce((acc, t) => acc + t.bytes_transferred, 0);
  const clients = new Set(transfers.map((t) => t.client)).size;

  return (
    <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5">
      <div className="flex items-center justify-between mb-3 gap-2">
        <h2 className="text-sm font-semibold text-white flex items-center gap-2">
          {transfers.length > 0 && <Spinner className="w-3.5 h-3.5 text-cyan-300" />}
          Active Transfers ({transfers.length})
        </h2>
        {transfers.length > 0 && (
          <span className="text-[11px] font-mono text-slate-400">{clients} client(s)</span>
        )}
      </div>
      {transfers.length > 0 ? (
        <>
          {transfers.length > 1 && totalBytes > 0 && (
            <div className="mb-3 space-y-1">
              <ProgressBar value={doneBytes / totalBytes} size="sm" label="All transfers" />
              <div className="text-[10px] font-mono text-slate-500">
                {formatBytes(doneBytes)} / {formatBytes(totalBytes)} across all transfers
              </div>
            </div>
          )}
          <div className="space-y-2.5 max-h-72 overflow-y-auto pr-1 netbork-scroll">
            {shown.map((tr) => {
              const frac = tr.total_bytes ? tr.bytes_transferred / tr.total_bytes : null;
              const secs = (tr.elapsed_ms ?? 0) / 1000;
              const rate = secs > 0.5 ? tr.bytes_transferred / secs : 0;
              return (
                <div
                  key={tr.id}
                  className="p-3 rounded-xl bg-slate-900/80 border border-slate-800 text-xs space-y-1.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="flex items-center gap-1.5 font-mono font-semibold">
                      <span className="text-cyan-400">{tr.protocol}</span>
                      <span className="text-slate-500">{tr.direction === 'upload' ? '↑' : '↓'}</span>
                    </span>
                    <span className="text-slate-400 font-mono truncate">{tr.client}</span>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-slate-200 truncate font-medium">{tr.filename}</span>
                    {frac != null && (
                      <span className="font-mono text-cyan-300 tabular-nums shrink-0">
                        {Math.floor(frac * 100)}%
                      </span>
                    )}
                  </div>
                  <ProgressBar
                    value={frac}
                    size="sm"
                    tone={tr.direction === 'upload' ? 'violet' : 'cyan'}
                    label={tr.filename}
                  />
                  <ProgressStats
                    done={tr.bytes_transferred}
                    total={tr.total_bytes ?? 0}
                    rate={rate}
                    elapsedMs={tr.elapsed_ms}
                  />
                </div>
              );
            })}
            {hidden > 0 && (
              <div className="text-center text-[11px] text-slate-500 font-mono py-1">
                + {hidden} more transfer(s) in flight
              </div>
            )}
          </div>
        </>
      ) : (
        <div className="py-10 text-center text-xs text-slate-500">No active large transfers in flight</div>
      )}
    </div>
  );
}
