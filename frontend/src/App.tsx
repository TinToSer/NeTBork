import { useCallback, useEffect, useRef, useState } from 'react';
import {
  Activity,
  FolderOpen,
  Globe,
  HardDrive,
  Network,
  Radio,
  Settings as SettingsIcon,
  Wifi,
  WifiOff,
  Zap,
} from 'lucide-react';
import { apiFetch, formatBps, formatUptime, wsUrl } from './api/client';
import type {
  ActiveTransfer,
  DnsQueryLogEntry,
  JobSnapshot,
  MetricsSnapshot,
  OverviewResponse,
  TelemetryEvent,
} from './types';
import { GlobalActivityBar, TaskTray, useTasks } from './tasks';
import { Spinner } from './components/Loaders';
import DashboardPage from './pages/Dashboard';
import FilesPage from './pages/Files';
import DnsPage from './pages/Dns';
import DhcpPage from './pages/Dhcp';
import NetBootPage from './pages/NetBoot';
import SettingsPage from './pages/Settings';

type TabId = 'dashboard' | 'files' | 'dns' | 'dhcp' | 'netboot' | 'settings';

export interface ThroughputPoint {
  ts: number;
  tx: number;
  rx: number;
}

export default function App() {
  const [tab, setTab] = useState<TabId>('dashboard');
  const [overview, setOverview] = useState<OverviewResponse | null>(null);
  const [metrics, setMetrics] = useState<MetricsSnapshot | null>(null);
  const [events, setEvents] = useState<TelemetryEvent[]>([]);
  const [liveDnsLogs, setLiveDnsLogs] = useState<DnsQueryLogEntry[]>([]);
  const [history, setHistory] = useState<ThroughputPoint[]>([]);
  const [wsConnected, setWsConnected] = useState(false);
  const [transfers, setTransfers] = useState<ActiveTransfer[]>([]);
  const { jobs, uploads, upsertJob, refreshJobs } = useTasks();
  const [toast, setToast] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null);
  const toastTimer = useRef<number | null>(null);

  const notify = useCallback((kind: 'ok' | 'err', text: string) => {
    setToast({ kind, text });
    if (toastTimer.current) window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 4000);
  }, []);

  const refreshOverview = useCallback(async () => {
    try {
      const data = await apiFetch<OverviewResponse>('/api/overview');
      setOverview(data);
      setMetrics(data.metrics);
      setEvents(data.events);
      setTransfers(data.transfers ?? []);
    } catch (e) {
      console.error('Failed to fetch overview:', e);
    }
  }, []);

  useEffect(() => {
    refreshOverview();
  }, [refreshOverview]);

  // Persistent live WebSocket connection for 1Hz metrics, events, DNS queries & service changes
  useEffect(() => {
    let ws: WebSocket | null = null;
    let reconnectTimer: number | null = null;
    let disposed = false;

    const connect = () => {
      if (disposed) return;
      ws = new WebSocket(wsUrl());
      ws.onopen = () => {
        setWsConnected(true);
        // Re-sync background jobs that may have progressed or finished while disconnected.
        refreshJobs();
      };
      ws.onclose = () => {
        setWsConnected(false);
        if (!disposed) {
          reconnectTimer = window.setTimeout(connect, 2000);
        }
      };
      ws.onerror = () => ws?.close();
      ws.onmessage = (ev) => {
        try {
          const msg = JSON.parse(ev.data);
          if (msg.type === 'metrics' && msg.data) {
            const m = msg.data as MetricsSnapshot;
            setMetrics(m);
            setHistory((prev) => [
              ...prev.slice(-59),
              { ts: Date.now(), tx: m.tx_bps, rx: m.rx_bps },
            ]);
          } else if (msg.type === 'event' && msg.data) {
            setEvents((prev) => [msg.data as TelemetryEvent, ...prev.slice(0, 199)]);
          } else if (msg.type === 'dns_query' && msg.data) {
            setLiveDnsLogs((prev) => [msg.data as DnsQueryLogEntry, ...prev.slice(0, 199)]);
          } else if (msg.type === 'transfers' && Array.isArray(msg.data)) {
            setTransfers(msg.data as ActiveTransfer[]);
          } else if (msg.type === 'job' && msg.data) {
            upsertJob(msg.data as JobSnapshot);
          } else if (msg.type === 'service_status_changed') {
            refreshOverview();
          }
        } catch {
          // ignore malformed frames
        }
      };
    };

    connect();
    return () => {
      disposed = true;
      if (reconnectTimer) window.clearTimeout(reconnectTimer);
      ws?.close();
    };
  }, [refreshOverview, refreshJobs, upsertJob]);

  const runningCount =
    overview?.services.filter((s) => s.state === 'running').length ?? 0;
  const totalCount = overview?.services.length ?? 7;

  const jobsRunning = jobs.some((j) => j.state === 'running');
  const uploadsRunning = uploads.some((u) => u.state === 'running');
  const navItems: Array<{
    id: TabId;
    label: string;
    icon: typeof Activity;
    badge?: string;
    busy?: boolean;
  }> = [
    { id: 'dashboard', label: 'Overview', icon: Activity, badge: `${runningCount}/${totalCount}` },
    { id: 'files', label: 'File Servers', icon: FolderOpen, busy: uploadsRunning },
    { id: 'dns', label: 'DNS Server', icon: Globe },
    { id: 'dhcp', label: 'DHCP & Proxy', icon: Network },
    { id: 'netboot', label: 'NetBoot Studio', icon: HardDrive, busy: jobsRunning },
    { id: 'settings', label: 'Settings', icon: SettingsIcon },
  ];

  return (
    <div className="h-screen overflow-hidden flex bg-[#070b14] text-slate-100">
      {/* Sidebar */}
      <aside className="w-64 shrink-0 border-r border-slate-800/80 bg-[#0a101d] flex flex-col overflow-y-auto">
        <div className="px-5 py-5 border-b border-slate-800/80 flex items-center gap-3">
          <div className="w-10 h-10 rounded-xl bg-gradient-to-br from-cyan-500 to-blue-600 flex items-center justify-center shadow-lg shadow-cyan-500/20">
            <Zap className="w-5 h-5 text-white" />
          </div>
          <div>
            <div className="font-bold tracking-tight text-lg text-white leading-none">
              {overview?.server_name || 'NetBork'}
            </div>
            <div className="text-[11px] font-mono text-cyan-400/90 mt-1">
              v{overview?.version || '1.1.0'} · Rust Async
            </div>
          </div>
        </div>

        <nav className="flex-1 p-3 space-y-1">
          {navItems.map((item) => {
            const Icon = item.icon;
            const active = tab === item.id;
            return (
              <button
                key={item.id}
                onClick={() => setTab(item.id)}
                className={`w-full flex items-center justify-between px-3.5 py-2.5 rounded-lg text-sm font-medium transition-all cursor-pointer ${
                  active
                    ? 'bg-cyan-500/15 text-cyan-300 border border-cyan-500/30 shadow-sm'
                    : 'text-slate-400 hover:text-slate-100 hover:bg-slate-800/60 border border-transparent'
                }`}
              >
                <span className="flex items-center gap-3">
                  <Icon className={`w-4 h-4 ${active ? 'text-cyan-400' : 'text-slate-500'}`} />
                  {item.label}
                </span>
                {item.busy ? (
                  <Spinner className="w-3.5 h-3.5 text-cyan-300" label={`${item.label} busy`} />
                ) : (
                  item.badge && (
                    <span className="text-[11px] font-mono px-1.5 py-0.5 rounded bg-slate-800 text-slate-300">
                      {item.badge}
                    </span>
                  )
                )}
              </button>
            );
          })}
        </nav>

        <div className="p-4 border-t border-slate-800/80 space-y-2.5 text-xs">
          <div className="flex items-center justify-between text-slate-400">
            <span className="flex items-center gap-1.5">
              <Radio className="w-3.5 h-3.5 text-cyan-400" />
              LAN IP
            </span>
            <span className="font-mono text-slate-200">{overview?.advertise_ip || '...'}</span>
          </div>
          <div className="flex items-center justify-between text-slate-400">
            <span>Uptime</span>
            <span className="font-mono text-slate-200">
              {metrics ? formatUptime(metrics.uptime_secs) : '0s'}
            </span>
          </div>
          <div className="flex items-center justify-between pt-1">
            <span className="text-slate-400">Telemetry</span>
            {wsConnected ? (
              <span className="inline-flex items-center gap-1.5 text-emerald-400 font-medium">
                <Wifi className="w-3.5 h-3.5" /> Live
              </span>
            ) : (
              <span className="inline-flex items-center gap-1.5 text-amber-400 font-medium">
                <WifiOff className="w-3.5 h-3.5" /> Reconnecting
              </span>
            )}
          </div>
          <div className="flex items-center justify-between pt-2 border-t border-slate-800/70 text-[11px]">
            <a
              href="https://tintoser.github.io/NeTBork/"
              target="_blank"
              rel="noreferrer"
              className="text-cyan-400 hover:text-cyan-300 hover:underline"
            >
              Docs & Guides ↗
            </a>
            <a
              href="https://github.com/TinToSer/NeTBork"
              target="_blank"
              rel="noreferrer"
              className="text-slate-400 hover:text-slate-200 hover:underline"
            >
              GitHub ↗
            </a>
          </div>
        </div>
      </aside>

      {/* Main content area */}
      <div className="flex-1 flex flex-col min-w-0">
        {/* Top bar */}
        <header className="relative h-14 border-b border-slate-800/80 bg-[#0a101d]/80 backdrop-blur px-6 flex items-center justify-between shrink-0">
          <GlobalActivityBar />
          <div className="flex items-center gap-3">
            <h1 className="text-base font-semibold text-white capitalize">
              {navItems.find((n) => n.id === tab)?.label}
            </h1>
            <span className="hidden sm:inline-block text-xs font-mono text-slate-400 bg-slate-900 border border-slate-800 px-2.5 py-0.5 rounded-full">
              {overview?.http_base_url || 'http://127.0.0.1:8000'}
            </span>
          </div>

          <div className="flex items-center gap-5 text-xs font-mono">
            <div className="hidden md:flex items-center gap-2 text-emerald-400">
              <span className="text-slate-500">TX</span>
              <span>{metrics ? formatBps(metrics.tx_bps) : '0 B/s'}</span>
            </div>
            <div className="hidden md:flex items-center gap-2 text-cyan-400">
              <span className="text-slate-500">RX</span>
              <span>{metrics ? formatBps(metrics.rx_bps) : '0 B/s'}</span>
            </div>
            <div className="flex items-center gap-2">
              <span
                className={`w-2 h-2 rounded-full ${
                  runningCount > 0 ? 'bg-emerald-400 animate-pulse' : 'bg-slate-600'
                }`}
              />
              <span className="text-slate-300">{runningCount} active</span>
            </div>
          </div>
        </header>

        {/* Page body */}
        <main className="flex-1 overflow-y-auto p-6">
          <div className="max-w-7xl mx-auto">
            {tab === 'dashboard' && (
              <DashboardPage
                overview={overview}
                transfers={transfers}
                metrics={metrics}
                events={events}
                history={history}
                onRefresh={refreshOverview}
                notify={notify}
              />
            )}
            {tab === 'files' && (
              <FilesPage overview={overview} onRefresh={refreshOverview} notify={notify} />
            )}
            {tab === 'dns' && (
              <DnsPage
                liveLogs={liveDnsLogs}
                overview={overview}
                onRefresh={refreshOverview}
                notify={notify}
              />
            )}
            {tab === 'dhcp' && (
              <DhcpPage overview={overview} onRefresh={refreshOverview} notify={notify} />
            )}
            {tab === 'netboot' && (
              <NetBootPage overview={overview} onRefresh={refreshOverview} notify={notify} />
            )}
            {tab === 'settings' && (
              <SettingsPage overview={overview} onRefresh={refreshOverview} notify={notify} />
            )}
          </div>
        </main>
      </div>

      {/* Background task center (ISO imports, downloads, uploads) */}
      <TaskTray />

      {/* Floating toast notification */}
      {toast && (
        <div
          role="status"
          className={`nb-fade-up fixed top-16 right-5 z-50 px-4 py-3 rounded-xl border shadow-2xl text-sm font-medium flex items-center gap-2.5 backdrop-blur-md ${
            toast.kind === 'ok'
              ? 'bg-emerald-950/90 border-emerald-500/40 text-emerald-200'
              : 'bg-rose-950/90 border-rose-500/40 text-rose-200'
          }`}
        >
          <span
            className={`w-2 h-2 rounded-full ${
              toast.kind === 'ok' ? 'bg-emerald-400' : 'bg-rose-400'
            }`}
          />
          {toast.text}
        </div>
      )}
    </div>
  );
}
