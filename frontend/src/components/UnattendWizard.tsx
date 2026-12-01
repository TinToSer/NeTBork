import { useCallback, useEffect, useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import {
  AlertTriangle,
  Check as CheckIcon,
  CheckCircle2,
  Copy,
  Disc,
  Eye,
  EyeOff,
  FileCode2,
  HardDrive,
  RefreshCw,
  ShieldAlert,
  UserCog,
} from 'lucide-react';
import { apiFetch, formatBytes } from '../api/client';
import type {
  UnattendForm,
  UnattendPartitionMode,
  UnattendPreview,
  WindowsInfo,
} from '../types';
import { Spinner } from './Loaders';

interface Props {
  value: UnattendForm;
  onChange: (next: UnattendForm) => void;
  /** Saved profile id; the ISO/edition lookup only works for a saved profile. */
  entryId: string;
  /** Raw autounattend.xml override typed in the profile (it wins over this form). */
  rawOverride: string;
  /** SMB share set on the profile: then Setup installs from the share and no staging partition exists. */
  smbShare: string;
  /** Optional callback to surface WindowsInfo (e.g. FTP readiness) to parent editor. */
  onInfoLoaded?: (info: WindowsInfo | null) => void;
}

type WizardTab = 'basics' | 'account' | 'disk' | 'preview';

const INPUT =
  'w-full bg-[#070b14] border border-slate-700/90 rounded-lg px-2.5 py-2 text-xs text-white disabled:opacity-50 focus:outline-none focus:border-cyan-500/70 transition-colors';

const LANGUAGES: [string, string][] = [
  ['en-US', 'English (United States)'],
  ['en-GB', 'English (United Kingdom)'],
  ['en-AU', 'English (Australia)'],
  ['en-CA', 'English (Canada)'],
  ['en-IN', 'English (India)'],
  ['de-DE', 'German'],
  ['fr-FR', 'French (France)'],
  ['fr-CA', 'French (Canada)'],
  ['es-ES', 'Spanish (Spain)'],
  ['es-MX', 'Spanish (Mexico)'],
  ['it-IT', 'Italian'],
  ['pt-BR', 'Portuguese (Brazil)'],
  ['pt-PT', 'Portuguese (Portugal)'],
  ['nl-NL', 'Dutch'],
  ['sv-SE', 'Swedish'],
  ['nb-NO', 'Norwegian'],
  ['da-DK', 'Danish'],
  ['fi-FI', 'Finnish'],
  ['pl-PL', 'Polish'],
  ['cs-CZ', 'Czech'],
  ['hu-HU', 'Hungarian'],
  ['ro-RO', 'Romanian'],
  ['tr-TR', 'Turkish'],
  ['el-GR', 'Greek'],
  ['ru-RU', 'Russian'],
  ['uk-UA', 'Ukrainian'],
  ['he-IL', 'Hebrew'],
  ['ar-SA', 'Arabic (Saudi Arabia)'],
  ['hi-IN', 'Hindi'],
  ['ja-JP', 'Japanese'],
  ['ko-KR', 'Korean'],
  ['zh-CN', 'Chinese (Simplified)'],
  ['zh-TW', 'Chinese (Traditional)'],
];

const TIME_ZONES = [
  'UTC',
  'Pacific Standard Time',
  'Mountain Standard Time',
  'US Mountain Standard Time',
  'Central Standard Time',
  'Eastern Standard Time',
  'Atlantic Standard Time',
  'Canada Central Standard Time',
  'Mexico Standard Time',
  'E. South America Standard Time',
  'Argentina Standard Time',
  'GMT Standard Time',
  'Greenwich Standard Time',
  'W. Europe Standard Time',
  'Central Europe Standard Time',
  'Romance Standard Time',
  'Central European Standard Time',
  'E. Europe Standard Time',
  'GTB Standard Time',
  'Turkey Standard Time',
  'Russian Standard Time',
  'Israel Standard Time',
  'Arab Standard Time',
  'Arabian Standard Time',
  'Egypt Standard Time',
  'South Africa Standard Time',
  'W. Central Africa Standard Time',
  'E. Africa Standard Time',
  'Iran Standard Time',
  'Pakistan Standard Time',
  'India Standard Time',
  'Bangladesh Standard Time',
  'SE Asia Standard Time',
  'China Standard Time',
  'Singapore Standard Time',
  'Taipei Standard Time',
  'W. Australia Standard Time',
  'Tokyo Standard Time',
  'Korea Standard Time',
  'AUS Eastern Standard Time',
  'E. Australia Standard Time',
  'New Zealand Standard Time',
  'Hawaiian Standard Time',
  'Alaskan Standard Time',
];

const KEY_RE = /^[A-Z0-9]{5}(-[A-Z0-9]{5}){4}$/;

function Field({
  label,
  hint,
  className = '',
  children,
}: {
  label: string;
  hint?: string;
  className?: string;
  children: ReactNode;
}) {
  return (
    <label className={`space-y-1 block ${className}`}>
      <span className="text-[11px] font-medium text-slate-300">{label}</span>
      {children}
      {hint && <span className="block text-[11px] text-slate-500 leading-snug">{hint}</span>}
    </label>
  );
}

function Check({
  checked,
  onChange,
  children,
  disabled,
  tone = 'default',
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  children: ReactNode;
  disabled?: boolean;
  tone?: 'default' | 'danger';
}) {
  return (
    <label
      className={`flex items-start gap-2 text-xs cursor-pointer select-none ${
        tone === 'danger' ? 'text-rose-200' : 'text-slate-300'
      } ${disabled ? 'opacity-50 cursor-not-allowed' : ''}`}
    >
      <input
        type="checkbox"
        className="mt-0.5 accent-cyan-500"
        checked={checked}
        disabled={disabled}
        onChange={(e) => onChange(e.target.checked)}
      />
      <span>{children}</span>
    </label>
  );
}

/** One horizontal bar showing the partitions NetBork will create. */
function LayoutBar({
  title,
  parts,
}: {
  title: string;
  parts: { label: string; sub?: string; grow: number; tone: string }[];
}) {
  return (
    <div className="space-y-1">
      <div className="text-[11px] font-medium text-slate-400">{title}</div>
      <div className="flex h-11 w-full overflow-hidden rounded-lg border border-slate-700/80 text-[10px] leading-tight">
        {parts.map((p, i) => (
          <div
            key={i}
            style={{ flexGrow: p.grow, flexBasis: 0, minWidth: 0 }}
            className={`flex flex-col items-center justify-center px-1 text-center ${p.tone} ${
              i > 0 ? 'border-l border-slate-900' : ''
            }`}
            title={p.sub ? `${p.label} — ${p.sub}` : p.label}
          >
            <span className="font-semibold truncate max-w-full">{p.label}</span>
            {p.sub && <span className="opacity-80 truncate max-w-full">{p.sub}</span>}
          </div>
        ))}
      </div>
    </div>
  );
}

export default function UnattendWizard({
  value,
  onChange,
  entryId,
  rawOverride,
  smbShare,
  onInfoLoaded,
}: Props) {
  const [tab, setTab] = useState<WizardTab>('basics');
  const [info, setInfo] = useState<WindowsInfo | null>(null);
  const [infoBusy, setInfoBusy] = useState(false);
  const [infoErr, setInfoErr] = useState('');
  const [preview, setPreview] = useState<UnattendPreview | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);
  const [previewErr, setPreviewErr] = useState('');
  const [previewTab, setPreviewTab] = useState<'gpt' | 'mbr'>('gpt');
  const [copiedXml, setCopiedXml] = useState(false);
  const [showPw, setShowPw] = useState(false);

  const set = <K extends keyof UnattendForm>(key: K, v: UnattendForm[K]) =>
    onChange({ ...value, [key]: v });
  const num = (raw: string, max = 1_000_000) => {
    const n = Math.floor(Number(raw));
    return Number.isFinite(n) ? Math.min(Math.max(n, 0), max) : 0;
  };

  const fetchInfo = useCallback(
    (signal?: { cancelled: boolean }) => {
      if (!entryId) {
        setInfo(null);
        onInfoLoaded?.(null);
        return;
      }
      setInfoBusy(true);
      setInfoErr('');
      apiFetch<WindowsInfo>(`/api/netboot/entries/${encodeURIComponent(entryId)}/windows-info`)
        .then((res) => {
          if (signal?.cancelled) return;
          setInfo(res);
          onInfoLoaded?.(res);
        })
        .catch((e: Error) => {
          if (signal?.cancelled) return;
          setInfoErr(e.message);
        })
        .finally(() => {
          if (!signal?.cancelled) setInfoBusy(false);
        });
    },
    [entryId, onInfoLoaded]
  );

  useEffect(() => {
    const signal = { cancelled: false };
    setInfo(null);
    fetchInfo(signal);
    return () => {
      signal.cancelled = true;
    };
  }, [fetchInfo]);

  const runPreview = useCallback(() => {
    setPreviewBusy(true);
    setPreviewErr('');
    apiFetch<UnattendPreview>('/api/netboot/unattend/preview', {
      method: 'POST',
      body: JSON.stringify({ form: value }),
    })
      .then(setPreview)
      .catch((e: Error) => setPreviewErr(e.message))
      .finally(() => setPreviewBusy(false));
  }, [value]);

  // Auto-generate XML preview when switching to the Preview tab
  useEffect(() => {
    if (value.enabled && tab === 'preview') {
      runPreview();
    }
  }, [value.enabled, tab, runPreview]);

  const keyTrim = value.product_key.trim().toUpperCase();
  const keyBad = keyTrim !== '' && !KEY_RE.test(keyTrim);
  const nameTrim = value.computer_name.trim();
  const nameBad = nameTrim !== '*' && nameTrim.length > 15;
  const hasCustomLocales =
    value.input_locale !== value.ui_language ||
    value.system_locale !== value.ui_language ||
    value.user_locale !== value.ui_language ||
    value.owner.trim() !== '' ||
    value.organization.trim() !== '';

  const longCmds = useMemo(
    () =>
      value.first_logon_commands
        .map((c, idx) => ({ idx: idx + 1, text: c.trim(), len: c.trim().length }))
        .filter((c) => c.len > 259),
    [value.first_logon_commands]
  );

  const problems = useMemo(() => {
    const p: string[] = [];
    if (value.enabled) {
      if (!value.username.trim()) p.push('Account needs a user name.');
      if (!value.password) {
        p.push(
          'Blank password: works for console login, but Windows blocks Remote Desktop & network sign-in.'
        );
      }
      if (keyBad) p.push('Product key format must be XXXXX-XXXXX-XXXXX-XXXXX-XXXXX (will be omitted).');
      if (nameBad) p.push('Computer name exceeds 15 characters (will be truncated).');
      for (const c of longCmds) {
        p.push(
          `First-logon command #${c.idx} is ${c.len} chars — Windows silently skips commands over 259 chars.`
        );
      }
    }
    return p;
  }, [value.enabled, value.username, value.password, keyBad, nameBad, longCmds]);

  const stagingMb = info?.install_image ? Math.ceil(info.install_image.bytes / 1048576) + 1024 : 0;
  const usesStaging = !smbShare.trim();
  const wipe = value.partition_mode === 'wipe_disk';
  const hasRawOverride = rawOverride.trim() !== '';
  const winSub = value.windows_size_gb > 0 ? `${value.windows_size_gb} GB` : 'rest of disk';

  const stagingPart = {
    label: 'NBSTAGE',
    sub: stagingMb ? `~${(stagingMb / 1024).toFixed(1)} GB` : 'temp',
    grow: 1.1,
    tone: 'bg-amber-500/25 text-amber-200',
  };
  const gptParts = [
    { label: 'EFI', sub: `${value.efi_size_mb} MB`, grow: 1, tone: 'bg-sky-500/25 text-sky-200' },
    { label: 'MSR', sub: '16 MB', grow: 0.6, tone: 'bg-slate-600/40 text-slate-300' },
    {
      label: value.windows_label || 'Windows',
      sub: winSub,
      grow: 5,
      tone: 'bg-emerald-500/25 text-emerald-200',
    },
    ...(usesStaging ? [stagingPart] : []),
  ];
  const mbrParts = [
    {
      label: 'System Res.',
      sub: `${value.reserved_size_mb} MB`,
      grow: 1.5,
      tone: 'bg-sky-500/25 text-sky-200',
    },
    {
      label: value.windows_label || 'Windows',
      sub: winSub,
      grow: 5,
      tone: 'bg-emerald-500/25 text-emerald-200',
    },
    ...(usesStaging ? [stagingPart] : []),
  ];

  const statusPill = (() => {
    if (hasRawOverride) {
      return {
        label: 'Raw XML override active',
        cls: 'border-amber-500/40 bg-amber-500/15 text-amber-300',
      };
    }
    if (value.enabled) {
      return wipe
        ? {
            label: value.force_wipe ? 'Unattended · Auto-wipe' : 'Unattended · Auto-partition',
            cls: 'border-rose-500/40 bg-rose-500/15 text-rose-200',
          }
        : {
            label: 'Unattended · Interactive disk',
            cls: 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300',
          };
    }
    if (info?.iso_answer_file) {
      return {
        label: 'Using ISO autounattend.xml',
        cls: 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300',
      };
    }
    return {
      label: 'Interactive Setup',
      cls: 'border-slate-700 bg-slate-800/60 text-slate-400',
    };
  })();

  const copyXml = () => {
    if (!preview) return;
    navigator.clipboard.writeText(preview[previewTab].xml);
    setCopiedXml(true);
    window.setTimeout(() => setCopiedXml(false), 1800);
  };

  const unifiedLocale =
    value.ui_language === value.input_locale &&
    value.ui_language === value.system_locale &&
    value.ui_language === value.user_locale
      ? value.ui_language
      : '';

  return (
    <div className="rounded-xl border border-slate-800 bg-[#090f1d] overflow-hidden font-sans">
      {/* Header with inline switch */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 border-b border-slate-800/80 bg-[#0b1324]">
        <div className="flex items-center gap-2.5 min-w-0">
          <FileCode2 className="w-4 h-4 text-cyan-400 shrink-0" />
          <span className="text-sm font-semibold text-white">Unattended Install</span>
          <span className={`text-[10px] font-medium px-2 py-0.5 rounded-full border ${statusPill.cls}`}>
            {statusPill.label}
          </span>
        </div>

        <div className="flex items-center gap-3">
          {entryId && value.enabled && (
            <button
              type="button"
              onClick={() => fetchInfo()}
              disabled={infoBusy}
              className="flex items-center gap-1 text-[11px] text-slate-400 hover:text-cyan-300 cursor-pointer disabled:opacity-50"
              title="Re-scan install.wim editions and ISO answer file"
            >
              {infoBusy ? <Spinner className="w-3 h-3" /> : <RefreshCw className="w-3 h-3" />}
              Re-read ISO
            </button>
          )}
          <button
            type="button"
            role="switch"
            aria-checked={value.enabled}
            aria-label="Enable unattended install form"
            onClick={() => set('enabled', !value.enabled)}
            className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors cursor-pointer ${
              value.enabled ? 'bg-cyan-500' : 'bg-slate-700'
            }`}
          >
            <span
              className={`inline-block h-3.5 w-3.5 rounded-full bg-white shadow transition-transform ${
                value.enabled ? 'translate-x-4.5' : 'translate-x-1'
              }`}
            />
          </button>
        </div>
      </div>

      {/* Concise Status Banner */}
      <div className="px-4 py-2.5 text-xs space-y-2 border-b border-slate-800/60 bg-[#070b14]/50">
        {hasRawOverride ? (
          <div className="flex items-start gap-2 text-amber-200">
            <AlertTriangle className="w-3.5 h-3.5 mt-0.5 shrink-0 text-amber-400" />
            <span>
              A raw <code className="font-mono">autounattend.xml</code> override is set under{' '}
              <b>Boot Files &amp; Advanced</b> and takes priority over this form.
            </span>
          </div>
        ) : !entryId ? (
          <div className="text-slate-400">
            Save this profile once so NetBork can read editions from <code className="font-mono">install.wim</code> and check for an ISO answer file.
          </div>
        ) : infoBusy && !info ? (
          <div className="flex items-center gap-2 text-slate-400">
            <Spinner className="w-3.5 h-3.5" /> Reading Windows image metadata...
          </div>
        ) : infoErr ? (
          <div className="text-rose-300">{infoErr}</div>
        ) : info?.iso_answer_file ? (
          value.enabled ? (
            <div className="flex items-start gap-2 text-amber-200">
              <AlertTriangle className="w-3.5 h-3.5 mt-0.5 shrink-0 text-amber-400" />
              <span>
                ISO ships its own <code className="font-mono">autounattend.xml</code>
                {info.iso_answer_file_bytes ? ` (${formatBytes(info.iso_answer_file_bytes)})` : ''}.
                This form is ON and will <b>replace</b> it.
              </span>
            </div>
          ) : (
            <div className="flex items-start gap-2 text-emerald-300">
              <CheckCircle2 className="w-3.5 h-3.5 mt-0.5 shrink-0" />
              <span>
                ISO ships its own <code className="font-mono">autounattend.xml</code>
                {info.iso_answer_file_bytes ? ` (${formatBytes(info.iso_answer_file_bytes)})` : ''}{' '}
                — NetBork passes it untouched to Setup. Toggle ON only to override it.
              </span>
            </div>
          )
        ) : (
          <div className="flex items-center justify-between gap-2 text-slate-400">
            <span>
              {value.enabled
                ? 'NetBork generates separate UEFI/GPT and BIOS/MBR answer files automatically.'
                : 'No answer file on this ISO — Setup will ask questions interactively. Toggle ON for zero-touch install.'}
            </span>
            {info?.images.length ? (
              <span className="font-mono text-[10px] text-cyan-400 shrink-0">
                {info.images.length} edition{info.images.length > 1 ? 's' : ''} in WIM
              </span>
            ) : null}
          </div>
        )}
      </div>

      {/* Form Body — only rendered when switched ON (uncluttered by default!) */}
      {value.enabled && (
        <div className="p-4 space-y-4">
          {/* Compact summary + Segmented Tabs */}
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="inline-flex items-center gap-1 p-1 rounded-xl bg-[#070b14] border border-slate-800">
              {(
                [
                  ['basics', 'Basics', Disc],
                  ['account', 'Account', UserCog],
                  ['disk', 'Disk & Partitions', HardDrive],
                  ['preview', 'Preview XML', FileCode2],
                ] as const
              ).map(([id, label, Icon]) => {
                const active = tab === id;
                return (
                  <button
                    key={id}
                    type="button"
                    onClick={() => setTab(id)}
                    className={`flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium transition cursor-pointer ${
                      active
                        ? 'bg-cyan-500/20 text-cyan-200 border border-cyan-500/35'
                        : 'text-slate-400 hover:text-slate-200 border border-transparent'
                    }`}
                  >
                    <Icon className="w-3.5 h-3.5" />
                    {label}
                    {id === 'disk' && wipe && (
                      <span className="w-1.5 h-1.5 rounded-full bg-rose-400" title="Erases disk" />
                    )}
                  </button>
                );
              })}
            </div>

            <div className="text-[11px] font-mono text-slate-400 truncate max-w-full">
              {value.image_name || 'Prompt edition'} · {value.ui_language} ·{' '}
              {value.username || 'no user'} · {wipe ? `Disk ${value.target_disk}` : 'Ask disk'}
            </div>
          </div>

          <datalist id="nb-langs">
            {LANGUAGES.map(([code, name]) => (
              <option key={code} value={code}>
                {name}
              </option>
            ))}
          </datalist>
          <datalist id="nb-tzs">
            {TIME_ZONES.map((z) => (
              <option key={z} value={z} />
            ))}
          </datalist>

          {/* TAB 1: BASICS */}
          {tab === 'basics' && (
            <div className="space-y-3.5">
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <Field
                  label="Windows Edition"
                  hint={
                    info?.images_error
                      ? `Could not read WIM: ${info.images_error}`
                      : info?.images.length
                        ? 'Auto-detected from install.wim.'
                        : 'Exact edition name (e.g. Windows 11 Pro) or leave empty to ask.'
                  }
                >
                  {info?.images.length ? (
                    <select
                      className={INPUT}
                      value={value.image_name}
                      onChange={(e) =>
                        onChange({ ...value, image_name: e.target.value, image_index: 0 })
                      }
                    >
                      <option value="">Ask during Setup</option>
                      {info.images.map((im) => (
                        <option key={im.index} value={im.name}>
                          {im.name} (#{im.index}, {formatBytes(im.total_bytes)})
                        </option>
                      ))}
                    </select>
                  ) : (
                    <input
                      className={INPUT}
                      value={value.image_name}
                      placeholder="Windows 11 Pro"
                      onChange={(e) =>
                        onChange({ ...value, image_name: e.target.value, image_index: 0 })
                      }
                    />
                  )}
                </Field>

                <Field
                  label="Product Key (optional)"
                  hint={
                    keyBad
                      ? 'Expected XXXXX-XXXXX-XXXXX-XXXXX-XXXXX.'
                      : 'Leave empty to activate later (digital licence / KMS).'
                  }
                >
                  <input
                    className={`${INPUT} font-mono ${keyBad ? 'border-rose-500/70' : ''}`}
                    value={value.product_key}
                    placeholder="XXXXX-XXXXX-XXXXX-XXXXX-XXXXX"
                    spellCheck={false}
                    onChange={(e) => set('product_key', e.target.value.toUpperCase())}
                  />
                </Field>

                <Field label="Language & Keyboard" hint="Sets UI, keyboard, system & regional locale.">
                  <select
                    className={INPUT}
                    value={unifiedLocale}
                    onChange={(e) => {
                      const c = e.target.value;
                      if (c) {
                        onChange({
                          ...value,
                          ui_language: c,
                          input_locale: c,
                          system_locale: c,
                          user_locale: c,
                        });
                      }
                    }}
                  >
                    {!unifiedLocale && <option value="">Custom mixed locales ({value.ui_language})</option>}
                    {LANGUAGES.map(([code, name]) => (
                      <option key={code} value={code}>
                        {name} ({code})
                      </option>
                    ))}
                  </select>
                </Field>

                <Field label="Time Zone" hint="Windows time-zone ID, e.g. W. Europe Standard Time.">
                  <input
                    className={INPUT}
                    list="nb-tzs"
                    value={value.time_zone}
                    onChange={(e) => set('time_zone', e.target.value)}
                  />
                </Field>

                <Field
                  label="Computer Name"
                  hint={nameBad ? 'Max 15 characters.' : '* lets Windows generate a unique name.'}
                >
                  <input
                    className={`${INPUT} font-mono ${nameBad ? 'border-rose-500/70' : ''}`}
                    value={value.computer_name}
                    onChange={(e) => set('computer_name', e.target.value)}
                  />
                </Field>
              </div>

              <details
                className="rounded-lg border border-slate-800/80 bg-[#070b14]/60 px-3 py-2 text-xs"
                open={hasCustomLocales}
              >
                <summary className="cursor-pointer text-slate-400 hover:text-slate-200 font-medium select-none">
                  Per-locale overrides &amp; registered owner (optional)
                </summary>
                <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3 mt-3">
                  <Field label="Display Language">
                    <input
                      className={INPUT}
                      list="nb-langs"
                      value={value.ui_language}
                      onChange={(e) => set('ui_language', e.target.value)}
                    />
                  </Field>
                  <Field label="Keyboard / Input Locale">
                    <input
                      className={INPUT}
                      list="nb-langs"
                      value={value.input_locale}
                      onChange={(e) => set('input_locale', e.target.value)}
                    />
                  </Field>
                  <Field label="System Locale">
                    <input
                      className={INPUT}
                      list="nb-langs"
                      value={value.system_locale}
                      onChange={(e) => set('system_locale', e.target.value)}
                    />
                  </Field>
                  <Field label="Regional Format">
                    <input
                      className={INPUT}
                      list="nb-langs"
                      value={value.user_locale}
                      onChange={(e) => set('user_locale', e.target.value)}
                    />
                  </Field>
                  <Field label="Registered Owner">
                    <input
                      className={INPUT}
                      value={value.owner}
                      onChange={(e) => set('owner', e.target.value)}
                    />
                  </Field>
                  <Field label="Organization">
                    <input
                      className={INPUT}
                      value={value.organization}
                      onChange={(e) => set('organization', e.target.value)}
                    />
                  </Field>
                </div>
              </details>
            </div>
          )}

          {/* TAB 2: ACCOUNT & POST-INSTALL */}
          {tab === 'account' && (
            <div className="space-y-3.5">
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <Field label="Local User Name" hint="Skips Microsoft Account prompt automatically.">
                  <input
                    className={INPUT}
                    value={value.username}
                    onChange={(e) => set('username', e.target.value)}
                  />
                </Field>
                <Field
                  label="Password"
                  hint="Plain text in answer file — use a temporary password and change after install."
                >
                  <div className="flex gap-1.5">
                    <input
                      className={INPUT}
                      type={showPw ? 'text' : 'password'}
                      autoComplete="new-password"
                      value={value.password}
                      onChange={(e) => set('password', e.target.value)}
                    />
                    <button
                      type="button"
                      onClick={() => setShowPw((s) => !s)}
                      className="px-2.5 rounded-lg border border-slate-700 text-slate-400 hover:text-white cursor-pointer"
                      title={showPw ? 'Hide password' : 'Show password'}
                    >
                      {showPw ? <EyeOff className="w-3.5 h-3.5" /> : <Eye className="w-3.5 h-3.5" />}
                    </button>
                  </div>
                </Field>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-x-6 gap-y-2.5 p-3 rounded-lg bg-[#070b14]/70 border border-slate-800/80">
                <Check checked={value.administrator} onChange={(v) => set('administrator', v)}>
                  Administrator account
                </Check>
                <Check checked={value.skip_oobe} onChange={(v) => set('skip_oobe', v)}>
                  Skip OOBE first-run screens
                </Check>
                <div className="flex items-center gap-2">
                  <Check checked={value.autologon} onChange={(v) => set('autologon', v)}>
                    Auto sign-in, times:
                  </Check>
                  <input
                    type="number"
                    min={1}
                    max={999}
                    disabled={!value.autologon}
                    value={value.autologon_count}
                    onChange={(e) => set('autologon_count', Math.max(1, num(e.target.value, 999)))}
                    className="w-16 bg-[#070b14] border border-slate-700 rounded-md px-2 py-1 text-xs text-white disabled:opacity-50"
                  />
                </div>
                <Check checked={value.enable_rdp} onChange={(v) => set('enable_rdp', v)}>
                  Enable Remote Desktop (RDP)
                </Check>
                <Field label="Network Location" className="sm:col-span-2 pt-1">
                  <select
                    className={`${INPUT} sm:max-w-xs`}
                    value={value.network_location}
                    onChange={(e) => set('network_location', e.target.value)}
                  >
                    <option value="Home">Home (Private)</option>
                    <option value="Work">Work (Private)</option>
                    <option value="Other">Public / Other</option>
                  </select>
                </Field>
              </div>

              <Field
                label="First-Logon Commands (one per line, elevated)"
                hint="Each line must stay under 260 characters (Windows RunOnce limit)."
              >
                <textarea
                  rows={3}
                  spellCheck={false}
                  placeholder="powershell -c Set-ExecutionPolicy RemoteSigned -Force"
                  className={`${INPUT} font-mono`}
                  value={value.first_logon_commands.join('\n')}
                  onChange={(e) => set('first_logon_commands', e.target.value.split('\n'))}
                />
              </Field>
            </div>
          )}

          {/* TAB 3: DISK & PARTITIONS */}
          {tab === 'disk' && (
            <div className="space-y-3.5">
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                {(
                  [
                    [
                      'interactive',
                      'Ask me during Setup',
                      'Standard Windows disk picker — nothing is erased automatically.',
                    ],
                    [
                      'wipe_disk',
                      'Erase & partition automatically',
                      'Zero-touch GPT/MBR layout (auto-detected per client firmware).',
                    ],
                  ] as [UnattendPartitionMode, string, string][]
                ).map(([mode, title, sub]) => (
                  <button
                    type="button"
                    key={mode}
                    onClick={() => set('partition_mode', mode)}
                    className={`text-left rounded-xl border p-3 cursor-pointer transition ${
                      value.partition_mode === mode
                        ? mode === 'wipe_disk'
                          ? 'border-rose-500/60 bg-rose-500/10'
                          : 'border-cyan-500/60 bg-cyan-500/10'
                        : 'border-slate-800 bg-[#070b14] hover:border-slate-600'
                    }`}
                  >
                    <div className="text-xs font-semibold text-white">{title}</div>
                    <div className="text-[11px] text-slate-400 mt-0.5 leading-snug">{sub}</div>
                  </button>
                ))}
              </div>

              {wipe && (
                <div className="space-y-3.5">
                  <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                    <Field label="Target Disk #" hint="Disk 0 is the primary disk.">
                      <input
                        type="number"
                        min={0}
                        className={INPUT}
                        value={value.target_disk}
                        onChange={(e) => set('target_disk', num(e.target.value, 63))}
                      />
                    </Field>
                    <Field label="Windows Size (GB)" hint="0 = fill remaining space.">
                      <input
                        type="number"
                        min={0}
                        className={INPUT}
                        value={value.windows_size_gb}
                        onChange={(e) => set('windows_size_gb', num(e.target.value, 65536))}
                      />
                    </Field>
                    <Field label="Volume Label">
                      <input
                        className={INPUT}
                        value={value.windows_label}
                        onChange={(e) => set('windows_label', e.target.value)}
                      />
                    </Field>
                  </div>

                  {/* Live Partition Diagram */}
                  <div className="space-y-2 p-3 rounded-xl bg-[#070b14] border border-slate-800">
                    <LayoutBar title="UEFI client (GPT)" parts={gptParts} />
                    <LayoutBar title="Legacy BIOS client (MBR)" parts={mbrParts} />
                    <p className="text-[11px] text-slate-500 pt-0.5">
                      {usesStaging
                        ? `Temporary NBSTAGE holds install.wim during Setup (~${
                            stagingMb ? (stagingMb / 1024).toFixed(1) : 'image + 1'
                          } GB).`
                        : 'Installing from SMB share — no staging partition needed.'}
                    </p>
                  </div>

                  <details className="rounded-lg border border-slate-800/80 bg-[#070b14]/60 px-3 py-2 text-xs">
                    <summary className="cursor-pointer text-slate-400 hover:text-slate-200 font-medium select-none">
                      Boot partition sizes (EFI {value.efi_size_mb} MB · System Reserved {value.reserved_size_mb} MB)
                    </summary>
                    <div className="grid grid-cols-2 gap-3 mt-2.5">
                      <Field label="EFI Partition (MB)" hint="UEFI/GPT machines.">
                        <input
                          type="number"
                          min={100}
                          className={INPUT}
                          value={value.efi_size_mb}
                          onChange={(e) => set('efi_size_mb', num(e.target.value, 4096))}
                        />
                      </Field>
                      <Field label="System Reserved (MB)" hint="BIOS/MBR machines.">
                        <input
                          type="number"
                          min={100}
                          className={INPUT}
                          value={value.reserved_size_mb}
                          onChange={(e) => set('reserved_size_mb', num(e.target.value, 4096))}
                        />
                      </Field>
                    </div>
                  </details>

                  {usesStaging && (
                    <div className="space-y-1">
                      <Check
                        checked={value.remove_staging_after_install}
                        onChange={(v) => set('remove_staging_after_install', v)}
                      >
                        Delete NBSTAGE and extend C: to full disk on first sign-in
                      </Check>
                      {value.remove_staging_after_install &&
                        !value.administrator &&
                        !value.autologon && (
                          <div className="pl-6 text-[11px] text-amber-300">
                            Requires Administrator or Auto sign-in; otherwise cleanup is skipped.
                          </div>
                        )}
                    </div>
                  )}

                  {/* Safety Gate */}
                  <div className="rounded-xl border border-rose-500/40 bg-rose-500/10 p-3 space-y-2 text-xs">
                    <div className="flex items-start gap-2 text-rose-200">
                      <ShieldAlert className="w-4 h-4 mt-0.5 shrink-0 text-rose-400" />
                      <span>
                        All partitions on <b>Disk {value.target_disk}</b> will be erased.
                        {value.force_wipe
                          ? ' Confirmation is OFF — non-empty disks are wiped immediately.'
                          : ' Blank disks format automatically; disks with existing data prompt for YES in WinPE.'}
                      </span>
                    </div>
                    <Check
                      tone="danger"
                      checked={value.force_wipe}
                      onChange={(v) => set('force_wipe', v)}
                    >
                      Skip YES prompt even on disks with existing data (lab / re-image mode)
                    </Check>
                  </div>
                </div>
              )}
            </div>
          )}

          {/* TAB 4: PREVIEW XML */}
          {tab === 'preview' && (
            <div className="space-y-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-1.5">
                  {(['gpt', 'mbr'] as const).map((t) => (
                    <button
                      type="button"
                      key={t}
                      onClick={() => setPreviewTab(t)}
                      className={`px-2.5 py-1 rounded-lg border text-[11px] font-medium cursor-pointer ${
                        previewTab === t
                          ? 'border-cyan-500/60 bg-cyan-500/15 text-cyan-200'
                          : 'border-slate-700 text-slate-400 hover:text-white'
                      }`}
                    >
                      {t === 'gpt' ? 'UEFI / GPT' : 'BIOS / MBR'}
                      {preview && ` (Partition ${preview[t].windows_partition_id})`}
                    </button>
                  ))}
                </div>
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    onClick={runPreview}
                    disabled={previewBusy}
                    className="flex items-center gap-1 px-2.5 py-1 rounded-lg border border-slate-700 text-[11px] text-slate-300 hover:text-white cursor-pointer disabled:opacity-50"
                  >
                    {previewBusy ? <Spinner className="w-3 h-3" /> : <RefreshCw className="w-3 h-3" />}
                    Refresh
                  </button>
                  {preview && (
                    <button
                      type="button"
                      onClick={copyXml}
                      className="flex items-center gap-1 px-2.5 py-1 rounded-lg border border-cyan-500/40 text-[11px] text-cyan-300 hover:bg-cyan-500/10 cursor-pointer"
                    >
                      {copiedXml ? <CheckIcon className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
                      {copiedXml ? 'Copied' : 'Copy XML'}
                    </button>
                  )}
                </div>
              </div>

              {previewErr && <div className="text-xs text-rose-300">{previewErr}</div>}
              {previewBusy && !preview && (
                <div className="flex items-center gap-2 py-8 justify-center text-xs text-slate-400">
                  <Spinner className="w-4 h-4" /> Rendering answer file...
                </div>
              )}
              {preview && (
                <>
                  {preview[previewTab].warnings.length > 0 && (
                    <ul className="space-y-1 rounded-lg border border-amber-500/40 bg-amber-500/10 p-2.5 text-xs text-amber-200">
                      {preview[previewTab].warnings.map((w) => (
                        <li key={w} className="flex gap-2">
                          <AlertTriangle className="w-3.5 h-3.5 mt-0.5 shrink-0" /> {w}
                        </li>
                      ))}
                    </ul>
                  )}
                  <pre className="max-h-72 overflow-auto bg-[#070b14] border border-slate-800 rounded-xl p-3 font-mono text-[11px] text-emerald-300 whitespace-pre netbork-scroll">
                    {preview[previewTab].xml}
                  </pre>
                </>
              )}
            </div>
          )}

          {/* Validation Alerts */}
          {problems.length > 0 && (
            <ul className="space-y-1 rounded-lg border border-amber-500/40 bg-amber-500/10 p-2.5 text-xs text-amber-200">
              {problems.map((p) => (
                <li key={p} className="flex gap-2">
                  <AlertTriangle className="w-3.5 h-3.5 mt-0.5 shrink-0 text-amber-400" /> {p}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
