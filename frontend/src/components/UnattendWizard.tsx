import { useEffect, useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  Disc,
  Eye,
  FileCode2,
  Globe2,
  HardDrive,
  KeyRound,
  Monitor,
  Play,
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
}

const INPUT =
  'w-full bg-[#070b14] border border-slate-700 rounded-lg px-2.5 py-2 text-white disabled:opacity-50 focus:outline-none focus:border-cyan-500/70';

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

function Section({
  icon,
  title,
  hint,
  children,
}: {
  icon: ReactNode;
  title: string;
  hint?: string;
  children: ReactNode;
}) {
  return (
    <div className="rounded-xl border border-slate-800 bg-[#0a1020] p-3.5 space-y-3">
      <div className="flex items-start gap-2.5">
        <span className="mt-0.5 text-cyan-400">{icon}</span>
        <div>
          <div className="text-[13px] font-semibold text-white">{title}</div>
          {hint && <div className="text-[11px] text-slate-500">{hint}</div>}
        </div>
      </div>
      {children}
    </div>
  );
}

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
      <span className="text-slate-400">{label}</span>
      {children}
      {hint && <span className="block text-[11px] text-slate-500">{hint}</span>}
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
      className={`flex items-start gap-2 ${
        tone === 'danger' ? 'text-rose-200' : 'text-slate-300'
      } ${disabled ? 'opacity-50' : ''}`}
    >
      <input
        type="checkbox"
        className="mt-0.5"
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
      <div className="text-[11px] text-slate-400">{title}</div>
      <div className="flex h-12 w-full overflow-hidden rounded-lg border border-slate-700 text-[10px] leading-tight">
        {parts.map((p, i) => (
          <div
            key={i}
            style={{ flexGrow: p.grow, flexBasis: 0, minWidth: 0 }}
            className={`flex flex-col items-center justify-center px-1 text-center ${p.tone} ${
              i > 0 ? 'border-l border-slate-900' : ''
            }`}
            title={p.sub ? `${p.label} - ${p.sub}` : p.label}
          >
            <span className="font-semibold truncate max-w-full">{p.label}</span>
            {p.sub && <span className="opacity-80 truncate max-w-full">{p.sub}</span>}
          </div>
        ))}
      </div>
    </div>
  );
}

export default function UnattendWizard({ value, onChange, entryId, rawOverride, smbShare }: Props) {
  const [open, setOpen] = useState(value.enabled);
  const [info, setInfo] = useState<WindowsInfo | null>(null);
  const [infoBusy, setInfoBusy] = useState(false);
  const [infoErr, setInfoErr] = useState('');
  const [preview, setPreview] = useState<UnattendPreview | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);
  const [previewErr, setPreviewErr] = useState('');
  const [previewTab, setPreviewTab] = useState<'gpt' | 'mbr'>('gpt');
  const [showPw, setShowPw] = useState(false);

  const set = <K extends keyof UnattendForm>(key: K, v: UnattendForm[K]) =>
    onChange({ ...value, [key]: v });
  const num = (raw: string, max = 1_000_000) => {
    const n = Math.floor(Number(raw));
    return Number.isFinite(n) ? Math.min(Math.max(n, 0), max) : 0;
  };

  const loadInfo = () => {
    if (!entryId) return;
    setInfoBusy(true);
    setInfoErr('');
    apiFetch<WindowsInfo>(`/api/netboot/entries/${encodeURIComponent(entryId)}/windows-info`)
      .then(setInfo)
      .catch((e: Error) => setInfoErr(e.message))
      .finally(() => setInfoBusy(false));
  };
  useEffect(() => {
    setInfo(null);
    loadInfo();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [entryId]);

  const runPreview = () => {
    setPreviewBusy(true);
    setPreviewErr('');
    apiFetch<UnattendPreview>('/api/netboot/unattend/preview', {
      method: 'POST',
      body: JSON.stringify({ form: value }),
    })
      .then(setPreview)
      .catch((e: Error) => setPreviewErr(e.message))
      .finally(() => setPreviewBusy(false));
  };

  const keyTrim = value.product_key.trim().toUpperCase();
  const keyBad = keyTrim !== '' && !KEY_RE.test(keyTrim);
  const nameTrim = value.computer_name.trim();
  const nameBad = nameTrim !== '*' && nameTrim.length > 15;

  const problems = useMemo(() => {
    const p: string[] = [];
    if (value.enabled) {
      if (!value.username.trim()) p.push('The first account needs a user name.');
      if (!value.password) {
        p.push('Empty password: allowed, but a blank-password Windows account can only sign in at the console (no Remote Desktop or network sign-in).');
      }
      if (keyBad) p.push('Product key must look like XXXXX-XXXXX-XXXXX-XXXXX-XXXXX (it will be left out).');
      if (nameBad) p.push('Computer name is longer than 15 characters (it will be shortened).');
      value.first_logon_commands
        .map((c) => c.trim())
        .filter((c) => c !== '')
        .forEach((c, i) => {
          if (c.length > 259) {
            p.push(
              `First-logon command ${i + 1} is ${c.length} characters. Windows silently skips first-logon commands over 259 characters; shorten it or run a script file instead.`
            );
          }
        });
    }
    return p;
  }, [value, keyBad, nameBad]);

  const stagingMb = info?.install_image ? Math.ceil(info.install_image.bytes / 1048576) + 1024 : 0;
  const usesStaging = !smbShare.trim();
  const wipe = value.partition_mode === 'wipe_disk';
  const winSub = value.windows_size_gb > 0 ? `${value.windows_size_gb} GB` : 'rest of disk';
  const stagingPart = {
    label: 'NBSTAGE',
    sub: stagingMb ? `~${(stagingMb / 1024).toFixed(1)} GB` : 'temporary',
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
    { label: 'System Reserved', sub: `${value.reserved_size_mb} MB`, grow: 1.6, tone: 'bg-sky-500/25 text-sky-200' },
    {
      label: value.windows_label || 'Windows',
      sub: winSub,
      grow: 5,
      tone: 'bg-emerald-500/25 text-emerald-200',
    },
    ...(usesStaging ? [stagingPart] : []),
  ];

  const sourceBanner = (() => {
    if (rawOverride.trim()) {
      return (
        <div className="flex items-start gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 p-2.5 text-amber-200">
          <AlertTriangle className="w-4 h-4 mt-0.5 shrink-0" />
          <span>
            A raw autounattend.xml override is filled in under <b>Advanced</b>. It takes priority over
            this form. Clear it to use the form.
          </span>
        </div>
      );
    }
    if (!entryId) {
      return (
        <div className="rounded-lg border border-slate-700 bg-slate-900/60 p-2.5 text-slate-400">
          Save the profile once to let NetBork read the ISO (editions, existing autounattend.xml, FTP
          readiness). You can still fill in the form now.
        </div>
      );
    }
    if (infoBusy && !info) {
      return (
        <div className="flex items-center gap-2 text-slate-400">
          <Spinner className="w-3.5 h-3.5" /> Reading the Windows image...
        </div>
      );
    }
    if (infoErr) {
      return <div className="rounded-lg border border-rose-500/40 bg-rose-500/10 p-2.5 text-rose-200">{infoErr}</div>;
    }
    if (info?.iso_answer_file) {
      return value.enabled ? (
        <div className="flex items-start gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 p-2.5 text-amber-200">
          <AlertTriangle className="w-4 h-4 mt-0.5 shrink-0" />
          <span>
            This ISO ships its own autounattend.xml
            {info.iso_answer_file_bytes ? ` (${formatBytes(info.iso_answer_file_bytes)})` : ''}. The form is
            switched on, so it <b>replaces</b> the ISO's file. Turn the form off to keep the ISO's own
            answers.
          </span>
        </div>
      ) : (
        <div className="flex items-start gap-2 rounded-lg border border-emerald-500/40 bg-emerald-500/10 p-2.5 text-emerald-200">
          <CheckCircle2 className="w-4 h-4 mt-0.5 shrink-0" />
          <span>
            This ISO ships its own autounattend.xml
            {info.iso_answer_file_bytes ? ` (${formatBytes(info.iso_answer_file_bytes)})` : ''}; NetBork hands
            it to Setup untouched. You don't need this form unless you want to replace it.
          </span>
        </div>
      );
    }
    return (
      <div className="flex items-start gap-2 rounded-lg border border-cyan-500/30 bg-cyan-500/10 p-2.5 text-cyan-100">
        <FileCode2 className="w-4 h-4 mt-0.5 shrink-0" />
        <span>
          This ISO has no autounattend.xml, so Setup would ask every question.{' '}
          {value.enabled
            ? 'The form below generates the answer file instead.'
            : 'Switch the form on to answer them all in advance, partitioning included.'}
        </span>
      </div>
    );
  })();

  return (
    <div className="sm:col-span-2 rounded-xl border border-cyan-500/30 bg-slate-950/50 font-sans">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        className="w-full flex items-center justify-between gap-3 px-3.5 py-3 cursor-pointer text-left"
      >
        <span className="flex items-center gap-2.5">
          {open ? <ChevronDown className="w-4 h-4 text-cyan-400" /> : <ChevronRight className="w-4 h-4 text-cyan-400" />}
          <span className="text-sm font-semibold text-white">Unattended install</span>
          <span
            className={`text-[10px] px-2 py-0.5 rounded-full border ${
              value.enabled
                ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300'
                : 'border-slate-700 bg-slate-800/60 text-slate-400'
            }`}
          >
            {value.enabled ? (wipe ? 'on · erases disk' : 'on') : 'off'}
          </span>
        </span>
        <span className="text-[11px] text-slate-500 hidden sm:block">
          Answer every Setup question in advance, including disk partitioning
        </span>
      </button>

      {open && (
        <div className="px-3.5 pb-3.5 space-y-3 text-xs">
          {sourceBanner}

          {info && !info.ftp_staging_ready && !smbShare.trim() && info.ftp_staging_reason && (
            <div className="flex items-start gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 p-2.5 text-amber-200">
              <AlertTriangle className="w-4 h-4 mt-0.5 shrink-0" />
              <span>Network install is not ready yet: {info.ftp_staging_reason}</span>
            </div>
          )}

          <Check checked={value.enabled} onChange={(v) => set('enabled', v)}>
            <b className="text-white">Generate the answer file from this form</b> (used instead of the ISO's own
            file when switched on)
          </Check>

          <div className={`space-y-3 ${value.enabled ? '' : 'opacity-60'}`}>
            {/* Edition & licence */}
            <Section
              icon={<Disc className="w-4 h-4" />}
              title="Edition & licence"
              hint="Which Windows edition to install, and the product key if you have one."
            >
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <Field
                  label="Edition"
                  hint={
                    info?.images_error
                      ? `Could not read the image: ${info.images_error}`
                      : info?.images.length
                        ? 'Read from install.wim of this ISO.'
                        : 'Type the exact edition name, e.g. "Windows 10 Pro". Empty = Setup asks.'
                  }
                >
                  {info?.images.length ? (
                    <select
                      className={INPUT}
                      value={value.image_name}
                      onChange={(e) => onChange({ ...value, image_name: e.target.value, image_index: 0 })}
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
                      placeholder="Windows 10 Pro"
                      onChange={(e) => onChange({ ...value, image_name: e.target.value, image_index: 0 })}
                    />
                  )}
                </Field>
                <Field
                  label="Product key (optional)"
                  hint={
                    keyBad
                      ? 'Not in XXXXX-XXXXX-XXXXX-XXXXX-XXXXX form: it will be left out.'
                      : 'Empty = install without a key; Windows activates later (digital licence / KMS).'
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
              </div>
            </Section>

            {/* Regional */}
            <Section icon={<Globe2 className="w-4 h-4" />} title="Language, keyboard & time zone">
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
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <Field label="Quick language preset" hint="Sets all four language fields below at once.">
                  <select
                    className={INPUT}
                    value=""
                    onChange={(e) => {
                      const c = e.target.value;
                      if (c)
                        onChange({
                          ...value,
                          ui_language: c,
                          input_locale: c,
                          system_locale: c,
                          user_locale: c,
                        });
                    }}
                  >
                    <option value="">Choose...</option>
                    {LANGUAGES.map(([code, name]) => (
                      <option key={code} value={code}>
                        {name} - {code}
                      </option>
                    ))}
                  </select>
                </Field>
                <Field label="Time zone" hint="Windows time-zone name, e.g. W. Europe Standard Time.">
                  <input
                    className={INPUT}
                    list="nb-tzs"
                    value={value.time_zone}
                    onChange={(e) => set('time_zone', e.target.value)}
                  />
                </Field>
                <Field label="Display language">
                  <input className={INPUT} list="nb-langs" value={value.ui_language} onChange={(e) => set('ui_language', e.target.value)} />
                </Field>
                <Field label="Keyboard layout / input locale">
                  <input className={INPUT} list="nb-langs" value={value.input_locale} onChange={(e) => set('input_locale', e.target.value)} />
                </Field>
                <Field label="System locale">
                  <input className={INPUT} list="nb-langs" value={value.system_locale} onChange={(e) => set('system_locale', e.target.value)} />
                </Field>
                <Field label="Regional format (user locale)">
                  <input className={INPUT} list="nb-langs" value={value.user_locale} onChange={(e) => set('user_locale', e.target.value)} />
                </Field>
              </div>
            </Section>

            {/* Machine */}
            <Section icon={<Monitor className="w-4 h-4" />} title="This computer">
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                <Field
                  label="Computer name"
                  hint={nameBad ? 'Max 15 characters.' : '* = let Windows pick a random name.'}
                >
                  <input
                    className={`${INPUT} font-mono ${nameBad ? 'border-rose-500/70' : ''}`}
                    value={value.computer_name}
                    onChange={(e) => set('computer_name', e.target.value)}
                  />
                </Field>
                <Field label="Registered owner">
                  <input className={INPUT} value={value.owner} onChange={(e) => set('owner', e.target.value)} />
                </Field>
                <Field label="Organization">
                  <input className={INPUT} value={value.organization} onChange={(e) => set('organization', e.target.value)} />
                </Field>
              </div>
            </Section>

            {/* Account */}
            <Section
              icon={<UserCog className="w-4 h-4" />}
              title="First account & first sign-in"
              hint="A local account is created, and the 'Let's get you connected / Microsoft account' questions are skipped."
            >
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <Field label="User name">
                  <input className={INPUT} value={value.username} onChange={(e) => set('username', e.target.value)} />
                </Field>
                <Field
                  label="Password"
                  hint="Stored in this profile and written, in plain text, into the answer file Setup downloads. Use a throw-away password and change it after install."
                >
                  <div className="flex gap-2">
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
                      className="px-2.5 rounded-lg border border-slate-700 text-slate-300 hover:text-white cursor-pointer"
                      title={showPw ? 'Hide' : 'Show'}
                    >
                      <Eye className="w-4 h-4" />
                    </button>
                  </div>
                </Field>
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-x-6 gap-y-2">
                <Check checked={value.administrator} onChange={(v) => set('administrator', v)}>
                  Make this account an administrator
                </Check>
                <Check checked={value.skip_oobe} onChange={(v) => set('skip_oobe', v)}>
                  Skip the first-run questions (OOBE)
                </Check>
                <div className="flex items-start gap-2">
                  <Check checked={value.autologon} onChange={(v) => set('autologon', v)}>
                    Sign in automatically, times:
                  </Check>
                  <input
                    type="number"
                    min={1}
                    max={999}
                    disabled={!value.autologon}
                    value={value.autologon_count}
                    onChange={(e) => set('autologon_count', Math.max(1, num(e.target.value, 999)))}
                    className="w-16 bg-[#070b14] border border-slate-700 rounded-lg px-2 py-1 text-white disabled:opacity-50"
                  />
                </div>
                <Check checked={value.enable_rdp} onChange={(v) => set('enable_rdp', v)}>
                  Turn on Remote Desktop at first sign-in
                </Check>
                <Field label="Network location">
                  <select className={INPUT} value={value.network_location} onChange={(e) => set('network_location', e.target.value)}>
                    <option value="Home">Home</option>
                    <option value="Work">Work</option>
                    <option value="Other">Public / Other</option>
                  </select>
                </Field>
              </div>
              <Field
                label="Extra commands at first sign-in (one per line)"
                hint="Run in order, elevated, after NetBork's own steps. Keep each line under 260 characters: Windows silently skips longer ones."
              >
                <textarea
                  rows={3}
                  spellCheck={false}
                  className={`${INPUT} font-mono`}
                  value={value.first_logon_commands.join('\n')}
                  onChange={(e) => set('first_logon_commands', e.target.value.split('\n'))}
                />
              </Field>
            </Section>

            {/* Disk */}
            <Section
              icon={<HardDrive className="w-4 h-4" />}
              title="Disk & partitioning"
              hint="Choose whether Setup asks you where to install, or NetBork prepares the disk by itself."
            >
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                {(
                  [
                    ['interactive', 'Ask me in Setup', 'Setup shows its normal "Where do you want to install Windows?" page.'],
                    ['wipe_disk', 'Erase the disk and partition automatically', 'No questions: NetBork creates the partitions below and installs into the Windows one.'],
                  ] as [UnattendPartitionMode, string, string][]
                ).map(([mode, title, sub]) => (
                  <button
                    type="button"
                    key={mode}
                    onClick={() => set('partition_mode', mode)}
                    className={`text-left rounded-lg border p-2.5 cursor-pointer ${
                      value.partition_mode === mode
                        ? mode === 'wipe_disk'
                          ? 'border-rose-500/60 bg-rose-500/10'
                          : 'border-cyan-500/60 bg-cyan-500/10'
                        : 'border-slate-700 bg-slate-900/40 hover:border-slate-500'
                    }`}
                  >
                    <div className="font-semibold text-white">{title}</div>
                    <div className="text-[11px] text-slate-400 mt-0.5">{sub}</div>
                  </button>
                ))}
              </div>

              {wipe && (
                <div className="space-y-3">
                  <div className="grid grid-cols-2 sm:grid-cols-4 gap-3">
                    <Field label="Target disk #" hint="Disk 0 is the first disk.">
                      <input type="number" min={0} className={INPUT} value={value.target_disk} onChange={(e) => set('target_disk', num(e.target.value, 63))} />
                    </Field>
                    <Field label="Windows size (GB)" hint="0 = all remaining space.">
                      <input type="number" min={0} className={INPUT} value={value.windows_size_gb} onChange={(e) => set('windows_size_gb', num(e.target.value, 65536))} />
                    </Field>
                    <Field label="Volume label">
                      <input className={INPUT} value={value.windows_label} onChange={(e) => set('windows_label', e.target.value)} />
                    </Field>
                    <div />
                    <Field label="EFI partition (MB)" hint="UEFI/GPT machines.">
                      <input type="number" min={100} className={INPUT} value={value.efi_size_mb} onChange={(e) => set('efi_size_mb', num(e.target.value, 4096))} />
                    </Field>
                    <Field label="System Reserved (MB)" hint="BIOS/MBR machines.">
                      <input type="number" min={100} className={INPUT} value={value.reserved_size_mb} onChange={(e) => set('reserved_size_mb', num(e.target.value, 4096))} />
                    </Field>
                  </div>

                  <div className="space-y-2.5">
                    <LayoutBar title="UEFI machine (GPT)" parts={gptParts} />
                    <LayoutBar title="Legacy BIOS machine (MBR)" parts={mbrParts} />
                    <p className="text-[11px] text-slate-500">
                      The firmware type is detected on the client automatically.{' '}
                      {usesStaging
                        ? `The temporary NBSTAGE partition holds install.wim during Setup (image size + 1 GB${
                            stagingMb ? `, about ${(stagingMb / 1024).toFixed(1)} GB here` : ''
                          }).`
                        : 'Setup reads the image from the SMB share, so no staging partition is created.'}
                    </p>
                  </div>

                  {usesStaging && (
                    <div className="space-y-1">
                      <Check checked={value.remove_staging_after_install} onChange={(v) => set('remove_staging_after_install', v)}>
                        After the first sign-in, delete the NBSTAGE partition and grow C: into the space
                      </Check>
                      {value.remove_staging_after_install && !value.administrator && !value.autologon && (
                        <div className="pl-6 text-[11px] text-amber-300">
                          Needs an administrator that signs in (make the account an administrator or turn on
                          auto-logon), otherwise the cleanup is skipped.
                        </div>
                      )}
                    </div>
                  )}

                  <div className="rounded-lg border border-rose-500/40 bg-rose-500/10 p-2.5 space-y-2">
                    <div className="flex items-start gap-2 text-rose-200">
                      <ShieldAlert className="w-4 h-4 mt-0.5 shrink-0" />
                      <span>
                        Every partition on disk {value.target_disk} of the booting machine is destroyed.
                        {value.force_wipe
                          ? ' Confirmation is OFF: a disk that already has data is wiped without asking.'
                          : ' A blank disk is formatted straight away; a disk that already has partitions makes WinPE ask you to type YES first.'}
                      </span>
                    </div>
                    <Check tone="danger" checked={value.force_wipe} onChange={(v) => set('force_wipe', v)}>
                      Don't ask for confirmation even if the disk has data (fully unattended, for lab/re-image use)
                    </Check>
                  </div>
                </div>
              )}
            </Section>
          </div>

          {problems.length > 0 && (
            <ul className="space-y-1 rounded-lg border border-amber-500/40 bg-amber-500/10 p-2.5 text-amber-200">
              {problems.map((p) => (
                <li key={p} className="flex gap-2">
                  <AlertTriangle className="w-3.5 h-3.5 mt-0.5 shrink-0" /> {p}
                </li>
              ))}
            </ul>
          )}

          <div className="flex flex-wrap items-center gap-3">
            <button
              type="button"
              onClick={runPreview}
              disabled={previewBusy}
              className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-cyan-500/50 text-cyan-300 hover:bg-cyan-500/10 cursor-pointer disabled:opacity-60"
            >
              {previewBusy ? <Spinner className="w-3.5 h-3.5" /> : <Play className="w-3.5 h-3.5" />} Preview generated
              answer file
            </button>
            {entryId && (
              <button
                type="button"
                onClick={loadInfo}
                disabled={infoBusy}
                className="flex items-center gap-1.5 text-slate-400 hover:text-white cursor-pointer disabled:opacity-60"
              >
                {infoBusy ? <Spinner className="w-3.5 h-3.5" /> : <Clock className="w-3.5 h-3.5" />} Re-read ISO
              </button>
            )}
            <span className="flex items-center gap-1 text-[11px] text-slate-500">
              <KeyRound className="w-3 h-3" /> Applies on the next boot of this profile after you save.
            </span>
          </div>

          {previewErr && <div className="text-rose-300">{previewErr}</div>}
          {preview && (
            <div className="space-y-2">
              <div className="flex gap-1.5">
                {(['gpt', 'mbr'] as const).map((t) => (
                  <button
                    type="button"
                    key={t}
                    onClick={() => setPreviewTab(t)}
                    className={`px-2.5 py-1 rounded-md border text-[11px] cursor-pointer ${
                      previewTab === t
                        ? 'border-cyan-500/60 bg-cyan-500/15 text-cyan-200'
                        : 'border-slate-700 text-slate-400 hover:text-white'
                    }`}
                  >
                    {t === 'gpt' ? 'UEFI / GPT' : 'BIOS / MBR'} (Windows = partition{' '}
                    {preview[t].windows_partition_id})
                  </button>
                ))}
              </div>
              {preview[previewTab].warnings.length > 0 && (
                <ul className="space-y-1 text-amber-200">
                  {preview[previewTab].warnings.map((w) => (
                    <li key={w} className="flex gap-2">
                      <AlertTriangle className="w-3.5 h-3.5 mt-0.5 shrink-0" /> {w}
                    </li>
                  ))}
                </ul>
              )}
              <pre className="max-h-80 overflow-auto bg-[#070b14] border border-slate-800 rounded-xl p-3 font-mono text-[11px] text-emerald-300 whitespace-pre">
                {preview[previewTab].xml}
              </pre>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
