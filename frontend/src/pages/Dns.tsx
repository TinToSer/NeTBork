import { memo, useCallback, useEffect, useState } from 'react';
import {
  Globe,
  Play,
  Plus,
  Save,
  Search,
  ShieldBan,
  Square,
  Trash2,
  Zap,
} from 'lucide-react';
import { apiFetch } from '../api/client';
import { PageSkeleton } from '../components/Loaders';
import VirtualTable from '../components/VirtualTable';
import type { DnsConfig, DnsQueryLogEntry, DnsRecordConfig, OverviewResponse } from '../types';

interface Props {
  liveLogs: DnsQueryLogEntry[];
  overview: OverviewResponse | null;
  onRefresh: () => void;
  notify: (kind: 'ok' | 'err', text: string) => void;
}

export default memo(function DnsPage({ liveLogs, overview, onRefresh, notify }: Props) {
  const [cfg, setCfg] = useState<DnsConfig | null>(null);
  const [cacheCount, setCacheCount] = useState(0);
  const [histLogs, setHistLogs] = useState<DnsQueryLogEntry[]>([]);
  const [upstreamsText, setUpstreamsText] = useState('');
  const [blocklistText, setBlocklistText] = useState('');

  // New record state
  const [recName, setRecName] = useState('');
  const [recType, setRecType] = useState('A');
  const [recVal, setRecVal] = useState('');
  const [recTtl, setRecTtl] = useState(300);

  // Resolver tester
  const [testName, setTestName] = useState('netbork.lan');
  const [testType, setTestType] = useState('A');
  const [testRes, setTestRes] = useState<{
    answers: string[];
    rcode: number;
    latency_us: number;
  } | null>(null);

  const load = useCallback(async () => {
    try {
      const data = await apiFetch<{
        config: DnsConfig;
        cache_entries: number;
        logs: DnsQueryLogEntry[];
      }>('/api/dns');
      setCfg(data.config);
      setCacheCount(data.cache_entries);
      setHistLogs(data.logs);
      setUpstreamsText(data.config.upstreams.join(', '));
      setBlocklistText(data.config.blocklist.join('\n'));
    } catch (e) {
      notify('err', (e as Error).message);
    }
  }, [notify]);

  useEffect(() => {
    load();
  }, [load]);

  const dnsService = overview?.services.find((s) => s.id === 'dns');

  const toggleDns = async () => {
    const action = dnsService?.state === 'running' ? 'stop' : 'start';
    try {
      await apiFetch(`/api/services/dns/${action}`, { method: 'POST' });
      notify('ok', `DNS server ${action === 'start' ? 'started' : 'stopped'}`);
      onRefresh();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const saveConfig = async () => {
    if (!cfg) return;
    const updated: DnsConfig = {
      ...cfg,
      upstreams: upstreamsText
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean),
      blocklist: blocklistText
        .split('\n')
        .map((s) => s.trim())
        .filter(Boolean),
    };
    try {
      await apiFetch('/api/dns/config', {
        method: 'PUT',
        body: JSON.stringify(updated),
      });
      setCfg(updated);
      notify('ok', 'DNS configuration saved');
      onRefresh();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const addRecord = async () => {
    if (!recName.trim() || !recVal.trim()) return;
    const rec: DnsRecordConfig = {
      id: '',
      name: recName.trim(),
      record_type: recType,
      value: recVal.trim(),
      ttl: recTtl,
      enabled: true,
    };
    try {
      await apiFetch('/api/dns/records', {
        method: 'POST',
        body: JSON.stringify(rec),
      });
      setRecName('');
      setRecVal('');
      notify('ok', `Added ${recType} record for ${rec.name}`);
      load();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const deleteRecord = async (id: string) => {
    try {
      await apiFetch(`/api/dns/records/${encodeURIComponent(id)}`, { method: 'DELETE' });
      notify('ok', 'Record deleted');
      load();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const flushCache = async () => {
    try {
      const res = await apiFetch<{ flushed: number }>('/api/dns/cache/flush', { method: 'POST' });
      setCacheCount(0);
      notify('ok', `Flushed ${res.flushed} cached DNS records`);
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const runLookup = async () => {
    if (!testName.trim()) return;
    try {
      const res = await apiFetch<{ answers: string[]; rcode: number; latency_us: number }>(
        '/api/dns/lookup',
        {
          method: 'POST',
          body: JSON.stringify({ name: testName.trim(), qtype: testType }),
        }
      );
      setTestRes(res);
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const mergedLogs = [...liveLogs, ...histLogs]
    .filter((v, i, arr) => arr.findIndex((x) => x.id === v.id) === i)
    .slice(0, 400);

  if (!cfg) return <PageSkeleton title="Loading DNS configuration..." />;

  return (
    <div className="space-y-6">
      {/* Header & Controls */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5">
        <div className="flex flex-wrap items-center justify-between gap-3 mb-5">
          <div className="flex items-center gap-3">
            <div className="w-10 h-10 rounded-xl bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-400">
              <Globe className="w-5 h-5" />
            </div>
            <div>
              <h2 className="text-sm font-semibold text-white">
                Authoritative + Forwarding DNS Engine
              </h2>
              <p className="text-xs text-slate-400">
                UDP & TCP · Local zones · Wildcards · DHCP auto-DNS · TTL cache ({cacheCount}{' '}
                entries)
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2">
            <button
              onClick={flushCache}
              className="px-3 py-1.5 rounded-lg text-xs font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
            >
              Flush Cache
            </button>
            <button
              onClick={saveConfig}
              className="flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-medium bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
            >
              <Save className="w-3.5 h-3.5" /> Save Config
            </button>
            <button
              onClick={toggleDns}
              className={`flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-medium cursor-pointer border ${
                dnsService?.state === 'running'
                  ? 'bg-rose-500/15 text-rose-300 border-rose-500/30 hover:bg-rose-500/25'
                  : 'bg-emerald-500/20 text-emerald-300 border-emerald-500/30 hover:bg-emerald-500/30'
              }`}
            >
              {dnsService?.state === 'running' ? (
                <>
                  <Square className="w-3 h-3" /> Stop DNS
                </>
              ) : (
                <>
                  <Play className="w-3.5 h-3.5" /> Start DNS
                </>
              )}
            </button>
          </div>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-4 gap-4 text-xs">
          <label className="space-y-1">
            <span className="text-slate-400">Listen Port (53 for LAN)</span>
            <input
              type="number"
              value={cfg.port}
              onChange={(e) => setCfg({ ...cfg, port: Number(e.target.value) })}
              className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
            />
          </label>
          <label className="space-y-1">
            <span className="text-slate-400">Local LAN Domain</span>
            <input
              value={cfg.local_domain}
              onChange={(e) => setCfg({ ...cfg, local_domain: e.target.value })}
              className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
            />
          </label>
          <label className="md:col-span-2 space-y-1">
            <span className="text-slate-400">Upstream Forwarders (comma-separated)</span>
            <input
              value={upstreamsText}
              onChange={(e) => setUpstreamsText(e.target.value)}
              className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
            />
          </label>
        </div>

        <div className="flex flex-wrap items-center gap-6 mt-4 text-xs text-slate-300">
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={cfg.enable_tcp}
              onChange={(e) => setCfg({ ...cfg, enable_tcp: e.target.checked })}
            />
            Enable TCP DNS (alongside UDP)
          </label>
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={cfg.register_dhcp_leases}
              onChange={(e) => setCfg({ ...cfg, register_dhcp_leases: e.target.checked })}
            />
            Auto-register DHCP lease hostnames (A + PTR)
          </label>
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={cfg.cache_enabled}
              onChange={(e) => setCfg({ ...cfg, cache_enabled: e.target.checked })}
            />
            Enable high-speed concurrent TTL cache
          </label>
        </div>
      </div>

      {/* Authoritative Records + Resolver Tester & Blocklist */}
      <div className="grid grid-cols-1 lg:grid-cols-3 gap-5">
        <div className="lg:col-span-2 bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-4">
          <h3 className="text-sm font-semibold text-white">
            Local Authoritative DNS Records ({cfg.records.length.toLocaleString()})
          </h3>
          <div className="grid grid-cols-12 gap-2 text-xs">
            <input
              value={recName}
              onChange={(e) => setRecName(e.target.value)}
              placeholder="host.lan or *.lab.lan"
              className="col-span-4 bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 font-mono text-white"
            />
            <select
              value={recType}
              onChange={(e) => setRecType(e.target.value)}
              className="col-span-2 bg-[#070b14] border border-slate-700 rounded-lg px-2 py-2 font-mono text-white"
            >
              {['A', 'AAAA', 'CNAME', 'TXT', 'MX', 'PTR', 'NS', 'SRV'].map((t) => (
                <option key={t} value={t}>
                  {t}
                </option>
              ))}
            </select>
            <input
              value={recVal}
              onChange={(e) => setRecVal(e.target.value)}
              placeholder="192.168.1.50"
              className="col-span-3 bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 font-mono text-white"
            />
            <input
              type="number"
              value={recTtl}
              onChange={(e) => setRecTtl(Number(e.target.value))}
              className="col-span-1 bg-[#070b14] border border-slate-700 rounded-lg px-2 py-2 font-mono text-white"
            />
            <button
              onClick={addRecord}
              className="col-span-2 flex items-center justify-center gap-1 rounded-lg bg-cyan-500 hover:bg-cyan-400 text-slate-950 font-semibold cursor-pointer"
            >
              <Plus className="w-3.5 h-3.5" /> Add
            </button>
          </div>

          <VirtualTable
            items={cfg.records}
            getRowKey={(r) => r.id}
            rowHeight={38}
            height={360}
            searchPlaceholder="Filter DNS records by domain, type, or value..."
            filterFn={(r, q) =>
              r.name.toLowerCase().includes(q) ||
              r.record_type.toLowerCase().includes(q) ||
              r.value.toLowerCase().includes(q)
            }
            emptyMessage="No local DNS records configured"
            columns={[
              {
                key: 'name',
                header: 'Domain',
                className: 'text-cyan-300',
                render: (r) => r.name,
              },
              {
                key: 'type',
                header: 'Type',
                render: (r) => (
                  <span className="px-1.5 py-0.5 rounded bg-violet-500/15 text-violet-300">
                    {r.record_type}
                  </span>
                ),
              },
              {
                key: 'value',
                header: 'Target Value',
                className: 'text-slate-200',
                render: (r) => r.value,
              },
              {
                key: 'ttl',
                header: 'TTL',
                className: 'text-slate-400',
                render: (r) => `${r.ttl}s`,
              },
              {
                key: 'del',
                header: 'Del',
                headerClassName: 'text-right',
                className: 'text-right',
                render: (r) => (
                  <button
                    onClick={() => deleteRecord(r.id)}
                    className="p-1 text-slate-400 hover:text-rose-400 cursor-pointer"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                ),
              },
            ]}
          />
        </div>

        {/* Right column: Live Tester + Sinkhole Blocklist */}
        <div className="space-y-5">
          <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3">
            <div className="flex items-center gap-2 text-sm font-semibold text-white">
              <Search className="w-4 h-4 text-cyan-400" /> Live DNS Resolver Test
            </div>
            <div className="flex gap-2 text-xs">
              <input
                value={testName}
                onChange={(e) => setTestName(e.target.value)}
                onKeyDown={(e) => e.key === 'Enter' && runLookup()}
                placeholder="domain to test"
                className="flex-1 bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 font-mono text-white"
              />
              <select
                value={testType}
                onChange={(e) => setTestType(e.target.value)}
                className="bg-[#070b14] border border-slate-700 rounded-lg px-2 py-2 font-mono text-white"
              >
                {['A', 'AAAA', 'CNAME', 'TXT', 'MX', 'PTR'].map((t) => (
                  <option key={t} value={t}>
                    {t}
                  </option>
                ))}
              </select>
              <button
                onClick={runLookup}
                className="px-3 py-2 rounded-lg bg-cyan-500/20 text-cyan-300 border border-cyan-500/40 font-semibold cursor-pointer"
              >
                <Zap className="w-3.5 h-3.5" />
              </button>
            </div>
            {testRes && (
              <div className="p-3 rounded-xl bg-[#070b14] border border-slate-800 font-mono text-xs space-y-1">
                <div className="flex justify-between text-slate-400">
                  <span>RCODE: {testRes.rcode === 0 ? 'NOERROR' : `CODE ${testRes.rcode}`}</span>
                  <span className="text-emerald-400">{testRes.latency_us} µs</span>
                </div>
                <div className="text-cyan-300 break-all">
                  {testRes.answers.length > 0 ? testRes.answers.join(', ') : '(no answers)'}
                </div>
              </div>
            )}
          </div>

          <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-2.5">
            <div className="flex items-center gap-2 text-sm font-semibold text-white">
              <ShieldBan className="w-4 h-4 text-rose-400" /> Domain Sinkhole / Blocklist
            </div>
            <p className="text-xs text-slate-400">
              One domain per line (blocks exact domain & subdomains → 0.0.0.0). Click Save Config to
              apply.
            </p>
            <textarea
              rows={5}
              value={blocklistText}
              onChange={(e) => setBlocklistText(e.target.value)}
              placeholder={"ads.example.com\ntracker.telemetry.net"}
              className="w-full bg-[#070b14] border border-slate-700 rounded-xl p-3 font-mono text-xs text-slate-200 overflow-y-auto"
            />
          </div>
        </div>
      </div>

      {/* Virtualized Live DNS Query Log */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3">
        <h3 className="text-sm font-semibold text-white">
          Live DNS Query Stream ({mergedLogs.length.toLocaleString()})
        </h3>
        <VirtualTable
          items={mergedLogs}
          getRowKey={(q) => q.id}
          rowHeight={34}
          height={320}
          searchPlaceholder="Filter queries by client IP, domain, source (local/dhcp/cache/blocked), or answer..."
          filterFn={(q, term) =>
            q.qname.toLowerCase().includes(term) ||
            q.client_ip.toLowerCase().includes(term) ||
            q.status.toLowerCase().includes(term) ||
            q.answer.toLowerCase().includes(term)
          }
          emptyMessage="No DNS queries logged yet — test a lookup above or point a device to NetBork DNS"
          columns={[
            {
              key: 'time',
              header: 'Time',
              className: 'text-slate-500 whitespace-nowrap',
              render: (q) => new Date(q.timestamp).toLocaleTimeString(),
            },
            {
              key: 'client',
              header: 'Client',
              className: 'text-slate-400 whitespace-nowrap',
              render: (q) => q.client_ip,
            },
            {
              key: 'qname',
              header: 'Query',
              className: 'text-slate-200',
              render: (q) => q.qname,
            },
            {
              key: 'type',
              header: 'Type',
              className: 'text-violet-300',
              render: (q) => q.qtype,
            },
            {
              key: 'status',
              header: 'Source',
              render: (q) => (
                <span
                  className={`px-1.5 py-0.5 rounded text-[10px] uppercase ${
                    q.status === 'local' || q.status === 'dhcp'
                      ? 'bg-cyan-500/20 text-cyan-300'
                      : q.status === 'cache'
                      ? 'bg-emerald-500/20 text-emerald-300'
                      : q.status === 'blocked'
                      ? 'bg-rose-500/20 text-rose-300'
                      : 'bg-slate-800 text-slate-300'
                  }`}
                >
                  {q.status}
                </span>
              ),
            },
            {
              key: 'answer',
              header: 'Answer',
              className: 'text-slate-300 truncate max-w-xs',
              render: (q) => q.answer,
            },
            {
              key: 'lat',
              header: 'Latency',
              headerClassName: 'text-right',
              className: 'text-right text-emerald-400 whitespace-nowrap',
              render: (q) => `${q.latency_us} µs`,
            },
          ]}
        />
      </div>
    </div>
  );
});
