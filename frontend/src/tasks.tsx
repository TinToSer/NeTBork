import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { ChevronDown, ChevronUp, CheckCircle2, X, XCircle, Ban, UploadCloud } from 'lucide-react';
import { apiFetch, formatBytes, uploadWithProgress } from './api/client';
import { JobProgressCard, ProgressBar, ProgressStats, Spinner, jobFraction } from './components/Loaders';
import type { JobSnapshot, UploadTask } from './types';

interface TasksApi {
  jobs: JobSnapshot[];
  uploads: UploadTask[];
  /** Merge a job snapshot from a REST response or WebSocket frame. */
  upsertJob: (job: JobSnapshot) => void;
  cancelJob: (id: string) => Promise<void>;
  dismissJob: (id: string) => void;
  /** Multipart upload tracked in the global task tray with live progress + cancel. */
  startUpload: <T>(label: string, url: string, body: FormData) => Promise<T>;
  dismissUpload: (id: string) => void;
  refreshJobs: () => Promise<void>;
}

const TasksContext = createContext<TasksApi | null>(null);

export function useTasks(): TasksApi {
  const ctx = useContext(TasksContext);
  if (!ctx) throw new Error('useTasks must be used inside <TasksProvider>');
  return ctx;
}

/** Most recent snapshot of a specific job (or undefined). */
export function useJob(id: string | null | undefined): JobSnapshot | undefined {
  const { jobs } = useTasks();
  return id ? jobs.find((j) => j.id === id) : undefined;
}

const AUTO_DISMISS_MS = 8000;

export function TasksProvider({ children }: { children: ReactNode }) {
  const [jobMap, setJobMap] = useState<Record<string, JobSnapshot>>({});
  const [dismissed, setDismissed] = useState<Record<string, true>>({});
  const [uploads, setUploads] = useState<UploadTask[]>([]);

  const upsertJob = useCallback((job: JobSnapshot) => {
    setJobMap((prev) => {
      const cur = prev[job.id];
      // Ignore stale frames that would move a finished job back to running.
      if (cur && cur.state !== 'running' && job.state === 'running') return prev;
      return { ...prev, [job.id]: job };
    });
  }, []);

  const refreshJobs = useCallback(async () => {
    try {
      const data = await apiFetch<{ jobs: JobSnapshot[] }>('/api/jobs');
      setJobMap((prev) => {
        const next = { ...prev };
        data.jobs.forEach((j) => (next[j.id] = j));
        return next;
      });
    } catch {
      // server may be restarting; WebSocket reconnect will retry
    }
  }, []);

  useEffect(() => {
    refreshJobs();
  }, [refreshJobs]);

  const dismissJob = useCallback((id: string) => setDismissed((d) => ({ ...d, [id]: true })), []);

  const cancelJob = useCallback(
    async (id: string) => {
      try {
        const res = await apiFetch<{ job: JobSnapshot }>(`/api/jobs/${encodeURIComponent(id)}/cancel`, {
          method: 'POST',
        });
        upsertJob(res.job);
      } catch {
        // ignore; final state arrives over the WebSocket
      }
    },
    [upsertJob]
  );

  const dismissUpload = useCallback((id: string) => setUploads((u) => u.filter((x) => x.id !== id)), []);

  const startUpload = useCallback(<T,>(label: string, url: string, body: FormData): Promise<T> => {
    const id = `up-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    const { promise, abort } = uploadWithProgress<T>(url, body, (p) => {
      setUploads((list) =>
        list.map((u) => (u.id === id ? { ...u, loaded: p.loaded, total: p.total || u.total, rate_bps: p.rate } : u))
      );
    });
    setUploads((list) => [
      ...list,
      { id, label, loaded: 0, total: 0, rate_bps: 0, started: Date.now(), state: 'running', cancel: abort },
    ]);
    const finish = (patch: Partial<UploadTask>) =>
      setUploads((list) => list.map((u) => (u.id === id ? { ...u, ...patch, cancel: undefined } : u)));
    promise.then(
      () => finish({ state: 'done' }),
      (e: Error) =>
        finish(e.name === 'AbortError' ? { state: 'cancelled' } : { state: 'error', error: e.message })
    );
    return promise;
  }, []);

  // Auto-dismiss finished items after a few seconds so the tray tidies itself.
  const timers = useRef<Record<string, number>>({});
  useEffect(() => {
    const finishedJobs = Object.values(jobMap).filter((j) => j.state === 'done' && !dismissed[j.id]);
    const finishedUploads = uploads.filter((u) => u.state === 'done');
    for (const j of finishedJobs) {
      if (!timers.current[j.id]) {
        timers.current[j.id] = window.setTimeout(() => dismissJob(j.id), AUTO_DISMISS_MS);
      }
    }
    for (const u of finishedUploads) {
      if (!timers.current[u.id]) {
        timers.current[u.id] = window.setTimeout(() => dismissUpload(u.id), AUTO_DISMISS_MS);
      }
    }
  }, [jobMap, uploads, dismissed, dismissJob, dismissUpload]);

  useEffect(() => {
    const t = timers.current;
    return () => Object.values(t).forEach((id) => window.clearTimeout(id));
  }, []);

  const jobs = useMemo(
    () =>
      Object.values(jobMap)
        .filter((j) => !dismissed[j.id])
        .sort((a, b) => b.started_at.localeCompare(a.started_at)),
    [jobMap, dismissed]
  );

  const api = useMemo<TasksApi>(
    () => ({ jobs, uploads, upsertJob, cancelJob, dismissJob, startUpload, dismissUpload, refreshJobs }),
    [jobs, uploads, upsertJob, cancelJob, dismissJob, startUpload, dismissUpload, refreshJobs]
  );

  return <TasksContext.Provider value={api}>{children}</TasksContext.Provider>;
}

/** Aggregate 0..1 progress across all running tasks (null when sizes are unknown). */
export function useAggregateProgress(): { running: number; fraction: number | null } {
  const { jobs, uploads } = useTasks();
  const runningJobs = jobs.filter((j) => j.state === 'running');
  const runningUploads = uploads.filter((u) => u.state === 'running');
  const running = runningJobs.length + runningUploads.length;
  let done = 0;
  let total = 0;
  for (const j of runningJobs) {
    if (j.total_bytes > 0) {
      done += j.done_bytes;
      total += j.total_bytes;
    }
  }
  for (const u of runningUploads) {
    if (u.total > 0) {
      done += u.loaded;
      total += u.total;
    }
  }
  // Show the known-size portion; when no task knows its size yet, the bar goes indeterminate.
  return { running, fraction: total > 0 ? done / total : null };
}

/** Thin page-top progress line visible on every tab while background work is running. */
export function GlobalActivityBar() {
  const { running, fraction } = useAggregateProgress();
  if (running === 0) return null;
  return (
    <div className="absolute left-0 right-0 bottom-0 translate-y-1/2 px-0 pointer-events-none" aria-hidden="true">
      <ProgressBar value={fraction} size="sm" />
    </div>
  );
}

/** Floating task center (bottom-right): live jobs and uploads, collapsible, with cancel buttons. */
export function TaskTray() {
  const { jobs, uploads, cancelJob, dismissJob, dismissUpload } = useTasks();
  const [collapsed, setCollapsed] = useState(false);
  const items = jobs.length + uploads.length;
  const { running, fraction } = useAggregateProgress();
  if (items === 0) return null;

  return (
    <div className="fixed bottom-5 right-5 z-40 w-[22rem] max-w-[calc(100vw-2.5rem)] rounded-2xl border border-slate-700/80 bg-[#0a101d]/95 backdrop-blur-md shadow-2xl shadow-black/50 nb-fade-up">
      <button
        onClick={() => setCollapsed((c) => !c)}
        className="w-full flex items-center justify-between gap-3 px-4 py-3 cursor-pointer"
        aria-expanded={!collapsed}
      >
        <span className="flex items-center gap-2 text-xs font-semibold text-white">
          {running > 0 ? (
            <Spinner className="w-4 h-4 text-cyan-300" />
          ) : (
            <CheckCircle2 className="w-4 h-4 text-emerald-400" />
          )}
          {running > 0 ? `${running} task${running > 1 ? 's' : ''} in progress` : 'All tasks finished'}
          {running > 0 && fraction != null && (
            <span className="font-mono text-cyan-300 tabular-nums">{Math.floor(fraction * 100)}%</span>
          )}
        </span>
        {collapsed ? (
          <ChevronUp className="w-4 h-4 text-slate-400" />
        ) : (
          <ChevronDown className="w-4 h-4 text-slate-400" />
        )}
      </button>
      {collapsed && running > 0 && (
        <div className="px-4 pb-3">
          <ProgressBar value={fraction} size="sm" />
        </div>
      )}
      {!collapsed && (
        <div className="px-3 pb-3 space-y-2 max-h-[50vh] overflow-y-auto netbork-scroll">
          {uploads.map((u) => (
            <UploadCard key={u.id} task={u} onDismiss={dismissUpload} />
          ))}
          {jobs.map((j) => (
            <JobProgressCard key={j.id} job={j} compact onCancel={cancelJob} onDismiss={dismissJob} />
          ))}
        </div>
      )}
    </div>
  );
}

function UploadCard({ task, onDismiss }: { task: UploadTask; onDismiss: (id: string) => void }) {
  const running = task.state === 'running';
  const frac = task.state === 'done' ? 1 : task.total > 0 ? task.loaded / task.total : null;
  const tone = task.state === 'done' ? 'emerald' : task.state === 'error' ? 'rose' : task.state === 'cancelled' ? 'amber' : 'violet';
  return (
    <div className="nb-fade-up rounded-xl border border-slate-700 bg-[#070b14] p-3 space-y-2">
      <div className="flex items-center justify-between gap-2">
        <span className="flex items-center gap-2 min-w-0 text-xs font-semibold text-white">
          {running ? (
            <UploadCloud className="w-4 h-4 text-violet-300 shrink-0 animate-pulse" />
          ) : task.state === 'done' ? (
            <CheckCircle2 className="w-4 h-4 text-emerald-400 shrink-0" />
          ) : task.state === 'cancelled' ? (
            <Ban className="w-4 h-4 text-amber-400 shrink-0" />
          ) : (
            <XCircle className="w-4 h-4 text-rose-400 shrink-0" />
          )}
          <span className="truncate">{task.label}</span>
        </span>
        <span className="flex items-center gap-2 shrink-0">
          {frac != null && (
            <span className="font-mono text-xs tabular-nums text-violet-200">{Math.floor(frac * 100)}%</span>
          )}
          {running && task.cancel ? (
            <button
              onClick={task.cancel}
              className="text-[11px] px-2 py-0.5 rounded-md bg-rose-500/15 text-rose-300 border border-rose-500/30 hover:bg-rose-500/25 cursor-pointer"
            >
              Cancel
            </button>
          ) : (
            !running && (
              <button
                onClick={() => onDismiss(task.id)}
                aria-label="Dismiss"
                className="p-0.5 rounded text-slate-500 hover:text-white cursor-pointer"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            )
          )}
        </span>
      </div>
      <ProgressBar value={frac} tone={tone} size="sm" active={running} label={task.label} />
      {running ? (
        <ProgressStats done={task.loaded} total={task.total} rate={task.rate_bps} />
      ) : (
        <div className={`text-[11px] ${task.state === 'error' ? 'text-rose-300' : 'text-slate-400'}`}>
          {task.state === 'done'
            ? `Uploaded ${formatBytes(task.total || task.loaded)}`
            : task.state === 'cancelled'
            ? 'Upload cancelled'
            : task.error}
        </div>
      )}
    </div>
  );
}

/** For callers that want a fraction from a job id quickly. */
export function useJobFraction(id: string | null | undefined): number | null {
  const job = useJob(id);
  return job ? jobFraction(job) : null;
}
