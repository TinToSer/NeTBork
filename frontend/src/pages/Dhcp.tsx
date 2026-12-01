import { memo, useCallback, useEffect, useState } from 'react';
import {
  Network,
  Pin,
  Play,
  Plus,
  RefreshCw,
  Save,
  ShieldCheck,
  Square,
  Trash2,
} from 'lucide-react';
import { apiFetch } from '../api/client';
import { PageSkeleton } from '../components/Loaders';
import VirtualTable from '../components/VirtualTable';
import type { DhcpConfig, DhcpLease, DhcpReservation, OverviewResponse } from '../types';

interface Props {
  overview: OverviewResponse | null;
  onRefresh: () => void;
  notify: (kind: 'ok' | 'err', text: string) => void;
}

export default memo(function DhcpPage({ overview, onRefresh, notify }: Props) {
  const [cfg, setCfg] = useState<DhcpConfig | null>(null);
  const [leases, setLeases] = useState<DhcpLease[]>([]);
  const [dnsText, setDnsText] = useState('');

  // New reservation form
  const [resMac, setResMac] = useState('');
  const [resIp, setResIp] = useState('');
  const [resHost, setResHost] = useState('');

  const load = useCallback(async () => {
    try {
      const data = await apiFetch<{ config: DhcpConfig; leases: DhcpLease[] }>('/api/dhcp');
      setCfg(data.config);
      setLeases(data.leases);
      setDnsText(data.config.dns_servers.join(', '));
    } catch (e) {
      notify('err', (e as Error).message);
    }
  }, [notify]);

  useEffect(() => {
    load();
  }, [load]);

  const activeSvc = overview?.services.find(
    (s) => (s.id === 'dhcp' || s.id === 'proxy_dhcp') && s.state === 'running'
  );

  const toggleService = async () => {
    if (!cfg) return;
    if (activeSvc) {
      await apiFetch(`/api/services/${activeSvc.id}/stop`, { method: 'POST' });
      notify('ok', `${activeSvc.name} stopped`);
    } else {
      const target = cfg.mode === 'proxy_only' ? 'proxy_dhcp' : 'dhcp';
      await apiFetch(`/api/services/${target}/start`, { method: 'POST' });
      notify('ok', `Starting ${target === 'proxy_dhcp' ? 'ProxyDHCP' : 'Full DHCPv4'}...`);
    }
    onRefresh();
  };

  const saveConfig = async () => {
    if (!cfg) return;
    const updated: DhcpConfig = {
      ...cfg,
      dns_servers: dnsText
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean),
    };
    try {
      await apiFetch('/api/dhcp/config', {
        method: 'PUT',
        body: JSON.stringify(updated),
      });
      setCfg(updated);
      notify('ok', 'DHCP configuration saved');
      onRefresh();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const addReservation = async (res?: DhcpReservation) => {
    const payload = res || {
      mac: resMac.trim(),
      ip: resIp.trim(),
      hostname: resHost.trim(),
    };
    if (!payload.mac || !payload.ip) return;
    try {
      await apiFetch('/api/dhcp/reservations', {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      if (!res) {
        setResMac('');
        setResIp('');
        setResHost('');
      }
      notify('ok', `Reserved ${payload.ip} for ${payload.mac}`);
      load();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const deleteReservation = async (mac: string) => {
    try {
      await apiFetch(`/api/dhcp/reservations/${encodeURIComponent(mac)}`, { method: 'DELETE' });
      notify('ok', `Removed reservation for ${mac}`);
      load();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const revokeLease = async (mac: string) => {
    try {
      await apiFetch(`/api/dhcp/leases/${encodeURIComponent(mac)}`, { method: 'DELETE' });
      notify('ok', `Revoked lease for ${mac}`);
      load();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  if (!cfg) return <PageSkeleton title="Loading DHCP configuration..." />;

  return (
    <div className="space-y-6">
      {/* Operating Mode Selector & Main Config */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="w-10 h-10 rounded-xl bg-cyan-500/15 border border-cyan-500/30 flex items-center justify-center text-cyan-400">
              <Network className="w-5 h-5" />
            </div>
            <div>
              <h2 className="text-sm font-semibold text-white">
                Ultrafast Zero-Alloc DHCPv4 & PXE ProxyDHCP Engine
              </h2>
              <p className="text-xs text-slate-400">
                O(1) lease allocator · RFC 2131 DHCPv4 + RFC 4578 PXE BIOS/UEFI/ARM64 + iPXE
                Loop-Breaker + UEFI HTTP Boot
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2">
            <button
              onClick={saveConfig}
              className="flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-medium bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
            >
              <Save className="w-3.5 h-3.5" /> Save Config
            </button>
            <button
              onClick={toggleService}
              className={`flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-medium cursor-pointer border ${
                activeSvc
                  ? 'bg-rose-500/15 text-rose-300 border-rose-500/30 hover:bg-rose-500/25'
                  : 'bg-emerald-500/20 text-emerald-300 border-emerald-500/30 hover:bg-emerald-500/30'
              }`}
            >
              {activeSvc ? (
                <>
                  <Square className="w-3 h-3" /> Stop {activeSvc.name}
                </>
              ) : (
                <>
                  <Play className="w-3.5 h-3.5" /> Start{' '}
                  {cfg.mode === 'proxy_only' ? 'ProxyDHCP' : 'DHCPv4'}
                </>
              )}
            </button>
          </div>
        </div>

        {/* Mode cards */}
        <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
          <button
            onClick={() => setCfg({ ...cfg, mode: 'proxy_only' })}
            className={`text-left p-4 rounded-xl border transition cursor-pointer ${
              cfg.mode === 'proxy_only'
                ? 'bg-cyan-500/10 border-cyan-500/50'
                : 'bg-[#070b14] border-slate-800 hover:border-slate-700'
            }`}
          >
            <div className="flex items-center justify-between mb-1">
              <span className="font-semibold text-sm text-white flex items-center gap-2">
                <ShieldCheck className="w-4 h-4 text-emerald-400" />
                ProxyDHCP Mode (Safe with Existing Router)
              </span>
              <span className="text-[10px] font-mono px-2 py-0.5 rounded-full bg-emerald-500/15 text-emerald-300">
                Recommended for LAN
              </span>
            </div>
            <p className="text-xs text-slate-400">
              Never assigns IP addresses — your existing router keeps handling IPs while NetBork
              exclusively answers PXE/iPXE/UEFI HTTP Boot clients on UDP 67 & {cfg.proxy_port}.
            </p>
          </button>

          <button
            onClick={() => setCfg({ ...cfg, mode: 'full' })}
            className={`text-left p-4 rounded-xl border transition cursor-pointer ${
              cfg.mode === 'full'
                ? 'bg-cyan-500/10 border-cyan-500/50'
                : 'bg-[#070b14] border-slate-800 hover:border-slate-700'
            }`}
          >
            <div className="flex items-center justify-between mb-1">
              <span className="font-semibold text-sm text-white">
                Full DHCPv4 Server + NetBoot
              </span>
              <span className="text-[10px] font-mono px-2 py-0.5 rounded-full bg-amber-500/15 text-amber-300">
                Isolated / Lab Subnet
              </span>
            </div>
            <p className="text-xs text-slate-400">
              Full DORA IP lease allocation, gateway, DNS servers, static reservations, automatic
              DNS registration, plus full PXE/iPXE NetBoot.
            </p>
          </button>
        </div>

        {/* Network Fields — only show IP-pool settings in Full DHCPv4 mode */}
        {cfg.mode === 'proxy_only' ? (
          <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4 text-xs items-end">
            <label className="space-y-1">
              <span className="text-slate-400">Default Next-Server IP</span>
              <input
                value={cfg.server_ip}
                onChange={(e) => setCfg({ ...cfg, server_ip: e.target.value })}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-slate-400">ProxyDHCP BINL Port (UDP)</span>
              <input
                type="number"
                value={cfg.proxy_port}
                onChange={(e) => setCfg({ ...cfg, proxy_port: Number(e.target.value) })}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
              />
            </label>
            <div className="p-2.5 rounded-lg bg-[#070b14] border border-slate-800 text-[11px] text-slate-400 leading-snug">
              Multi-adapter hosts (VMware, Hyper-V, LAN): replies automatically advertise each
              adapter&apos;s own IP.
            </div>
          </div>
        ) : (
          <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-4 text-xs">
            <label className="space-y-1">
              <span className="text-slate-400">Server / Next-Server IP</span>
              <input
                value={cfg.server_ip}
                onChange={(e) => setCfg({ ...cfg, server_ip: e.target.value })}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-slate-400">Subnet Mask</span>
              <input
                value={cfg.subnet_mask}
                onChange={(e) => setCfg({ ...cfg, subnet_mask: e.target.value })}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-slate-400">Pool Start IP</span>
              <input
                value={cfg.pool_start}
                onChange={(e) => setCfg({ ...cfg, pool_start: e.target.value })}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-slate-400">Pool End IP</span>
              <input
                value={cfg.pool_end}
                onChange={(e) => setCfg({ ...cfg, pool_end: e.target.value })}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-slate-400">Default Gateway (Option 3)</span>
              <input
                value={cfg.router}
                onChange={(e) => setCfg({ ...cfg, router: e.target.value })}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-slate-400">DNS Servers (Option 6)</span>
              <input
                value={dnsText}
                onChange={(e) => setDnsText(e.target.value)}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-slate-400">Domain Name (Option 15)</span>
              <input
                value={cfg.domain_name}
                onChange={(e) => setCfg({ ...cfg, domain_name: e.target.value })}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-slate-400">Lease Duration (seconds)</span>
              <input
                type="number"
                value={cfg.lease_time_secs}
                onChange={(e) => setCfg({ ...cfg, lease_time_secs: Number(e.target.value) })}
                className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
              />
            </label>
          </div>
        )}

        <label className="inline-flex items-center gap-2 text-xs text-slate-300">
          <input
            type="checkbox"
            checked={cfg.pxe_enabled}
            onChange={(e) => setCfg({ ...cfg, pxe_enabled: e.target.checked })}
          />
          Enable PXE / iPXE / UEFI HTTP Boot architecture auto-routing (Options 60, 66, 67, 77, 93)
        </label>
      </div>

      {/* Virtualized Active Leases + Static Reservations (smooth at 10,000+ clients!) */}
      <div className="grid grid-cols-1 xl:grid-cols-2 gap-5">
        {/* Leases */}
        <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3">
          <div className="flex items-center justify-between">
            <h3 className="text-sm font-semibold text-white">
              Active Client Leases ({leases.length.toLocaleString()})
            </h3>
            <button
              onClick={load}
              className="text-xs text-cyan-400 hover:text-cyan-300 flex items-center gap-1 cursor-pointer"
            >
              <RefreshCw className="w-3 h-3" /> Refresh
            </button>
          </div>

          <VirtualTable
            items={leases}
            getRowKey={(l) => l.mac}
            rowHeight={44}
            height={440}
            searchPlaceholder="Filter leases by IP, MAC, hostname, arch or vendor..."
            filterFn={(l, q) =>
              l.ip.toLowerCase().includes(q) ||
              l.mac.toLowerCase().includes(q) ||
              l.hostname.toLowerCase().includes(q) ||
              (l.client_arch?.toLowerCase().includes(q) ?? false) ||
              (l.vendor_class?.toLowerCase().includes(q) ?? false)
            }
            emptyMessage="No active DHCP leases matching filter"
            columns={[
              {
                key: 'ip',
                header: 'IP Address',
                className: 'text-cyan-300 whitespace-nowrap',
                render: (l) => (
                  <div className="flex items-center gap-1.5">
                    <span>{l.ip}</span>
                    {l.is_static && (
                      <span className="text-[9px] px-1 rounded bg-emerald-500/20 text-emerald-300">
                        STATIC
                      </span>
                    )}
                  </div>
                ),
              },
              {
                key: 'mac',
                header: 'MAC',
                className: 'text-slate-300 whitespace-nowrap',
                render: (l) => l.mac,
              },
              {
                key: 'host',
                header: 'Host / Arch',
                render: (l) => (
                  <div className="min-w-0">
                    <div className="text-slate-200 truncate max-w-[160px]">
                      {l.hostname || '—'}
                    </div>
                    {l.client_arch && (
                      <div className="text-[10px] text-amber-400 truncate">{l.client_arch}</div>
                    )}
                  </div>
                ),
              },
              {
                key: 'actions',
                header: 'Actions',
                headerClassName: 'text-right',
                className: 'text-right whitespace-nowrap',
                render: (l) => (
                  <div className="inline-flex items-center gap-1">
                    <button
                      onClick={() =>
                        addReservation({ mac: l.mac, ip: l.ip, hostname: l.hostname })
                      }
                      title="Pin as Static Reservation"
                      className="p-1 text-slate-400 hover:text-cyan-300 cursor-pointer"
                    >
                      <Pin className="w-3.5 h-3.5" />
                    </button>
                    <button
                      onClick={() => revokeLease(l.mac)}
                      title="Revoke Lease"
                      className="p-1 text-slate-400 hover:text-rose-400 cursor-pointer"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                  </div>
                ),
              },
            ]}
          />
        </div>

        {/* Static Reservations */}
        <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-4">
          <h3 className="text-sm font-semibold text-white">
            Static MAC Reservations ({cfg.reservations.length.toLocaleString()})
          </h3>
          <div className="grid grid-cols-12 gap-2 text-xs">
            <input
              value={resMac}
              onChange={(e) => setResMac(e.target.value)}
              placeholder="aa:bb:cc:dd:ee:ff"
              className="col-span-4 bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 font-mono text-white"
            />
            <input
              value={resIp}
              onChange={(e) => setResIp(e.target.value)}
              placeholder="192.168.1.50"
              className="col-span-3 bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 font-mono text-white"
            />
            <input
              value={resHost}
              onChange={(e) => setResHost(e.target.value)}
              placeholder="workstation-01"
              className="col-span-3 bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 font-mono text-white"
            />
            <button
              onClick={() => addReservation()}
              className="col-span-2 flex items-center justify-center gap-1 rounded-lg bg-cyan-500 hover:bg-cyan-400 text-slate-950 font-semibold cursor-pointer"
            >
              <Plus className="w-3.5 h-3.5" /> Pin
            </button>
          </div>

          <VirtualTable
            items={cfg.reservations}
            getRowKey={(r) => r.mac}
            rowHeight={40}
            height={390}
            searchPlaceholder="Filter reservations by MAC, IP, or hostname..."
            filterFn={(r, q) =>
              r.mac.toLowerCase().includes(q) ||
              r.ip.toLowerCase().includes(q) ||
              r.hostname.toLowerCase().includes(q)
            }
            emptyMessage="No static reservations configured"
            columns={[
              {
                key: 'mac',
                header: 'MAC',
                className: 'text-slate-300 whitespace-nowrap',
                render: (r) => r.mac,
              },
              {
                key: 'ip',
                header: 'Fixed IP',
                className: 'text-emerald-300 whitespace-nowrap',
                render: (r) => r.ip,
              },
              {
                key: 'host',
                header: 'Hostname',
                className: 'text-slate-200 truncate max-w-[160px]',
                render: (r) => r.hostname || '—',
              },
              {
                key: 'del',
                header: 'Del',
                headerClassName: 'text-right',
                className: 'text-right',
                render: (r) => (
                  <button
                    onClick={() => deleteReservation(r.mac)}
                    className="p-1 text-slate-400 hover:text-rose-400 cursor-pointer"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                ),
              },
            ]}
          />
        </div>
      </div>
    </div>
  );
});
