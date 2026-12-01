import { memo, useCallback, useEffect, useState } from 'react';
import { Lock, Network, RefreshCw, Save, Shield } from 'lucide-react';
import { apiFetch } from '../api/client';
import { PageSkeleton } from '../components/Loaders';
import type { AppConfig, OverviewResponse } from '../types';

interface Props {
  overview: OverviewResponse | null;
  onRefresh: () => void;
  notify: (kind: 'ok' | 'err', text: string) => void;
}

export default memo(function SettingsPage({ overview, onRefresh, notify }: Props) {
  const [cfg, setCfg] = useState<AppConfig | null>(null);
  const [regenBusy, setRegenBusy] = useState(false);

  const load = useCallback(async () => {
    try {
      const data = await apiFetch<AppConfig>('/api/config');
      setCfg(data);
    } catch (e) {
      notify('err', (e as Error).message);
    }
  }, [notify]);

  useEffect(() => {
    load();
  }, [load]);

  const save = async () => {
    if (!cfg) return;
    try {
      await apiFetch('/api/config', { method: 'PUT', body: JSON.stringify(cfg) });
      notify('ok', 'Global settings saved to netbork.toml');
      onRefresh();
    } catch (e) {
      notify('err', (e as Error).message);
    }
  };

  const applyInterfaceIp = (ip: string) => {
    if (!cfg) return;
    const octets = ip.split('.');
    const nextCfg: AppConfig = {
      ...cfg,
      general: { ...cfg.general, advertise_ip: ip },
      ftp: { ...cfg.ftp, pasv_advertise_ip: ip },
      dhcp: {
        ...cfg.dhcp,
        server_ip: ip,
        ...(octets.length === 4
          ? {
              pool_start: `${octets[0]}.${octets[1]}.${octets[2]}.100`,
              pool_end: `${octets[0]}.${octets[1]}.${octets[2]}.200`,
              router: `${octets[0]}.${octets[1]}.${octets[2]}.1`,
            }
          : {}),
      },
    };
    setCfg(nextCfg);
    notify('ok', `Selected ${ip} — click Save Global Settings to persist`);
  };

  const regenerateCert = async () => {
    setRegenBusy(true);
    try {
      const res = await apiFetch<{ cert_path: string }>('/api/tls/regenerate', { method: 'POST' });
      notify('ok', `Regenerated SAN TLS cert at ${res.cert_path}`);
    } catch (e) {
      notify('err', (e as Error).message);
    } finally {
      setRegenBusy(false);
    }
  };

  if (!cfg) return <PageSkeleton title="Loading settings..." />;

  const ipv4Ifaces = (overview?.interfaces ?? []).filter((i) => i.is_ipv4);

  return (
    <div className="space-y-6">
      {/* General Settings */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-4">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="text-sm font-semibold text-white">Portable Server Settings</h2>
            <p className="text-xs text-slate-400">
              All configuration and state lives next to the single portable NetBork executable
            </p>
          </div>
          <button
            onClick={save}
            className="flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-cyan-500 hover:bg-cyan-400 text-slate-950 cursor-pointer"
          >
            <Save className="w-3.5 h-3.5" /> Save Global Settings
          </button>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4 text-xs">
          <label className="space-y-1">
            <span className="text-slate-400">Server Name</span>
            <input
              value={cfg.general.server_name}
              onChange={(e) =>
                setCfg({ ...cfg, general: { ...cfg.general, server_name: e.target.value } })
              }
              className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 text-white"
            />
          </label>
          <label className="space-y-1">
            <span className="text-slate-400">Advertised LAN IP</span>
            <input
              value={cfg.general.advertise_ip}
              onChange={(e) =>
                setCfg({ ...cfg, general: { ...cfg.general, advertise_ip: e.target.value } })
              }
              className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
            />
          </label>
          <label className="space-y-1">
            <span className="text-slate-400">Web Dashboard Port</span>
            <input
              type="number"
              value={cfg.web_ui.port}
              onChange={(e) =>
                setCfg({ ...cfg, web_ui: { ...cfg.web_ui, port: Number(e.target.value) } })
              }
              className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
            />
          </label>
          <label className="space-y-1">
            <span className="text-slate-400">Data Directory</span>
            <input
              value={cfg.general.data_dir}
              onChange={(e) =>
                setCfg({ ...cfg, general: { ...cfg.general, data_dir: e.target.value } })
              }
              className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
            />
          </label>
          <label className="space-y-1">
            <span className="text-slate-400">Shared File Root</span>
            <input
              value={cfg.http_files.root_dir}
              onChange={(e) =>
                setCfg({
                  ...cfg,
                  general: { ...cfg.general, root_dir: e.target.value },
                  http_files: { ...cfg.http_files, root_dir: e.target.value },
                  ftp: { ...cfg.ftp, root_dir: e.target.value },
                })
              }
              className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
            />
          </label>
          <label className="space-y-1">
            <span className="text-slate-400">TFTP Root Directory</span>
            <input
              value={cfg.tftp.root_dir}
              onChange={(e) =>
                setCfg({ ...cfg, tftp: { ...cfg.tftp, root_dir: e.target.value } })
              }
              className="w-full bg-[#070b14] border border-slate-700 rounded-lg px-3 py-2 font-mono text-white"
            />
          </label>
        </div>
      </div>

      {/* Network Interfaces */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3">
        <div className="flex items-center gap-2">
          <Network className="w-4 h-4 text-cyan-400" />
          <h3 className="text-sm font-semibold text-white">Detected IPv4 Network Interfaces</h3>
        </div>
        <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-3">
          {ipv4Ifaces.map((iface) => {
            const active = cfg.general.advertise_ip === iface.ip;
            return (
              <div
                key={`${iface.name}-${iface.ip}`}
                className={`p-3.5 rounded-xl border flex items-center justify-between gap-3 ${
                  active
                    ? 'bg-cyan-500/10 border-cyan-500/40'
                    : 'bg-[#070b14] border-slate-800'
                }`}
              >
                <div className="min-w-0">
                  <div className="text-xs font-semibold text-white truncate">{iface.name}</div>
                  <div className="text-xs font-mono text-cyan-300 mt-0.5">{iface.ip}</div>
                  {iface.netmask && (
                    <div className="text-[10px] font-mono text-slate-500">
                      Mask: {iface.netmask}
                    </div>
                  )}
                </div>
                <button
                  onClick={() => applyInterfaceIp(iface.ip)}
                  className="px-2.5 py-1.5 rounded-lg text-[11px] font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 shrink-0 cursor-pointer"
                >
                  {active ? 'Selected' : 'Use IP'}
                </button>
              </div>
            );
          })}
        </div>
      </div>

      {/* TLS Certificate */}
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 flex flex-wrap items-center justify-between gap-4">
        <div className="flex items-center gap-3">
          <div className="w-10 h-10 rounded-xl bg-emerald-500/15 border border-emerald-500/30 flex items-center justify-center text-emerald-400">
            <Lock className="w-5 h-5" />
          </div>
          <div>
            <h3 className="text-sm font-semibold text-white flex items-center gap-2">
              Pure-Rust TLS / HTTPS Certificate (rustls)
              <Shield className="w-3.5 h-3.5 text-emerald-400" />
            </h3>
            <p className="text-xs text-slate-400">
              Automatically generates an X.509 SAN certificate covering all detected LAN IPs and
              localhost — zero OpenSSL dependencies.
            </p>
          </div>
        </div>
        <button
          disabled={regenBusy}
          onClick={regenerateCert}
          className="flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-medium bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer disabled:opacity-50"
        >
          <RefreshCw className={`w-3.5 h-3.5 ${regenBusy ? 'animate-spin' : ''}`} />
          Regenerate Self-Signed Cert
        </button>
      </div>
    </div>
  );
});
