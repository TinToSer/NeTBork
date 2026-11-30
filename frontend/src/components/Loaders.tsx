import { CheckCircle2, Loader2, XCircle, X, Ban } from 'lucide-react';
import { formatBps, formatBytes, formatDurationMs, formatEta } from '../api/client';
import type { JobSnapshot } from '../types';

type Tone = 'cyan' | 'emerald' | 'amber' | 'rose' | 'violet';

const TONE_FILL: Record<Tone, string> = {
  cyan: 'bg-gradient-to-r from-cyan-500 via-sky-400 to-cyan-300',
  emerald: 'bg-gradient-to-r from-emerald-500 to-teal-300',
  amber: 'bg-gradient-to-r from-amber-500 to-yellow-300',
  rose: 'bg-gradient-to-r from-rose-600 to-rose-400',
  violet: 'bg-gradient-to-r from-violet-500 to-fuchsia-400',
};

/** Rotating ring spinner for buttons and inline busy states. */
export function Spinner({ className = 'w-4 h-4', label }: { className?: string; label?: string }) {
  return (
    <Loader2
      className={`animate-spin shrink-0 ${className}`}
      aria-label={label ?? 'Loading'}
      role="status"
    />
  );
}

/**
 * Progress bar. Pass `value` (0..1) for determinate progress with animated stripes and a
 * glowing tip; omit it for an indeterminate sweeping bar (unknown duration).
 */
export function ProgressBar({
  value,
  tone = 'cyan',
  size = 'md',
  active = true,
  label,
}: {
  value?: number | null;
  tone?: Tone;
  size?: 'sm' | 'md' | 'lg';
  active?: boolean;
  label?: string;
}) {
  const h = size === 'sm' ? 'h-1.5' : size === 'lg' ? 'h-3' : 'h-2';
  const determinate = value != null && isFinite(value);
  const pct = determinate ? Math.max(0, Math.min(1, value as number)) * 100 : 0;
  return (
    <div
      className={`nb-bar-track rounded-full ${h}`}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={determinate ? Math.round(pct) : undefined}
    >
      {determinate ? (
        <div
          className={`nb-bar-fill rounded-full ${TONE_FILL[tone]} ${active && pct < 100 ? 'nb-active' : ''}`}
          style={{ width: `${Math.max(pct, active ? 2 : 0)}%` }}
        />
      ) : (
        <div className={`nb-bar-indeterminate ${TONE_FILL[tone]}`} />
      )}
    </div>
  );
}

/** Shimmering placeholder block. */
export function Skeleton({ className = 'h-4 w-full' }: { className?: string }) {
  return <div className={`nb-skeleton ${className}`} aria-hidden="true" />;
}

/** Full-page skeleton shown while a tab's data loads (replaces plain "Loading..." text). */
export function PageSkeleton({ title }: { title: string }) {
  return (
    <div className="space-y-5" role="status" aria-label={title}>
      <div className="flex items-center gap-3 text-sm text-slate-400">
        <span className="relative flex w-3 h-3">
          <span className="nb-pulse-ring absolute inline-flex w-full h-full rounded-full bg-cyan-400" />
          <span className="relative inline-flex w-3 h-3 rounded-full bg-cyan-400" />
        </span>
        {title}
      </div>
      <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
        {[0, 1, 2].map((i) => (
          <div key={i} className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3">
            <Skeleton className="h-4 w-1/2" />
            <Skeleton className="h-8 w-3/4" />
            <Skeleton className="h-3 w-full" />
          </div>
        ))}
      </div>
      <div className="bg-[#0c1322] border border-slate-800/80 rounded-2xl p-5 space-y-3">
        {[0, 1, 2, 3, 4].map((i) => (
          <Skeleton key={i} className="h-9 w-full" />
        ))}
      </div>
    </div>
  );
}

/** Compact stats line under a progress bar: "1.2 GB / 4.4 GB · 312 MB/s · 11s left". */
export function ProgressStats({
  done,
  total,
  rate,
  elapsedMs,
}: {
  done: number;
  total: number;
  rate: number;
  elapsedMs?: number;
}) {
  const eta = total > 0 ? formatEta(total - done, rate) : '';
  return (
    <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 font-mono text-[11px] text-slate-400">
      <span className="text-slate-200">
        {formatBytes(done)}
        {total > 0 ? ` / ${formatBytes(total)}` : ''}
      </span>
      {rate > 0 && <span>· {formatBps(rate)}</span>}
      {eta && <span className="text-cyan-300">· {eta} left</span>}
      {!eta && elapsedMs != null && elapsedMs > 1500 && <span>· {formatDurationMs(elapsedMs)}</span>}
    </div>
  );
}

export function jobFraction(job: Pick<JobSnapshot, 'done_bytes' | 'total_bytes' | 'state'>): number | null {
  if (job.state === 'done') return 1;
  if (job.total_bytes > 0) return job.done_bytes / job.total_bytes;
  return null;
}

/** Rich card for a background job (ISO import, bootloader download...). */
export function JobProgressCard({
  job,
  onCancel,
  onDismiss,
  compact = false,
}: {
  job: JobSnapshot;
  onCancel?: (id: string) => void;
  onDismiss?: (id: string) => void;
  compact?: boolean;
}) {
  const running = job.state === 'running';
  const frac = jobFraction(job);
  const tone: Tone =
    job.state === 'done' ? 'emerald' : job.state === 'error' ? 'rose' : job.state === 'cancelled' ? 'amber' : 'cyan';
  const pct = frac != null ? Math.floor(frac * 100) : null;

  return (
    <div
      className={`nb-fade-up rounded-xl border bg-[#070b14] ${
        running ? 'border-cyan-500/40' : job.state === 'done' ? 'border-emerald-500/40' : 'border-slate-700'
      } ${compact ? 'p-3' : 'p-4'} space-y-2`}
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex items-center gap-2 min-w-0">
          {running ? (
            <Spinner className="w-4 h-4 text-cyan-300" />
          ) : job.state === 'done' ? (
            <CheckCircle2 className="w-4 h-4 text-emerald-400 shrink-0" />
          ) : job.state === 'cancelled' ? (
            <Ban className="w-4 h-4 text-amber-400 shrink-0" />
          ) : (
            <XCircle className="w-4 h-4 text-rose-400 shrink-0" />
          )}
          <span className="text-xs font-semibold text-white truncate">{job.title}</span>
        </div>
        <div className="flex items-center gap-2 shrink-0">
          {pct != null && (
            <span
              className={`font-mono text-xs tabular-nums ${
                running ? 'text-cyan-300' : job.state === 'done' ? 'text-emerald-300' : 'text-slate-400'
              }`}
            >
              {pct}%
            </span>
          )}
          {running && onCancel && (
            <button
              onClick={() => onCancel(job.id)}
              className="text-[11px] px-2 py-0.5 rounded-md bg-rose-500/15 text-rose-300 border border-rose-500/30 hover:bg-rose-500/25 cursor-pointer"
            >
              Cancel
            </button>
          )}
          {!running && onDismiss && (
            <button
              onClick={() => onDismiss(job.id)}
              aria-label="Dismiss"
              className="p-0.5 rounded text-slate-500 hover:text-white cursor-pointer"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          )}
        </div>
      </div>

      <ProgressBar value={frac} tone={tone} active={running} size={compact ? 'sm' : 'md'} label={job.title} />

      {running ? (
        <div className="space-y-0.5">
          <ProgressStats
            done={job.done_bytes}
            total={job.total_bytes}
            rate={job.rate_bps}
            elapsedMs={job.elapsed_ms}
          />
          {job.current && (
            <div className="font-mono text-[10px] text-slate-500 truncate">
              {job.total_items > 0 && (
                <span className="text-slate-400">
                  [{Math.min(job.done_items + 1, job.total_items)}/{job.total_items}]{' '}
                </span>
              )}
              {job.current}
            </div>
          )}
        </div>
      ) : (
        <div className={`text-[11px] ${job.state === 'error' ? 'text-rose-300' : 'text-slate-400'} break-words`}>
          {job.state === 'done'
            ? `Completed in ${formatDurationMs(job.elapsed_ms)} · ${formatBytes(job.done_bytes)}${
                job.done_items ? ` · ${job.done_items} file(s)` : ''
              }`
            : job.error || job.state}
        </div>
      )}
    </div>
  );
}
