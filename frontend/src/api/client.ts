export async function apiFetch<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, {
    ...init,
    headers: {
      ...(init?.body && !(init.body instanceof FormData)
        ? { 'Content-Type': 'application/json' }
        : {}),
      ...(init?.headers || {}),
    },
  });
  const text = await res.text();
  let data: unknown = {};
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = { raw: text };
    }
  }
  if (!res.ok) {
    const errMsg =
      typeof data === 'object' && data !== null && 'error' in data
        ? String((data as { error: unknown }).error)
        : `HTTP ${res.status}`;
    throw new Error(errMsg);
  }
  return data as T;
}

export interface UploadProgress {
  loaded: number;
  total: number;
  /** Smoothed bytes/sec. */
  rate: number;
}

/**
 * Multipart upload with real byte-level progress (fetch() cannot report upload progress).
 * Returns the parsed JSON body plus an `abort` handle for cancellation.
 */
export function uploadWithProgress<T>(
  path: string,
  body: FormData,
  onProgress: (p: UploadProgress) => void
): { promise: Promise<T>; abort: () => void } {
  const xhr = new XMLHttpRequest();
  let lastLoaded = 0;
  let lastAt = performance.now();
  let ema = 0;
  const promise = new Promise<T>((resolve, reject) => {
    xhr.open('POST', path);
    xhr.upload.onprogress = (ev) => {
      const now = performance.now();
      const dt = Math.max(1, now - lastAt) / 1000;
      const inst = (ev.loaded - lastLoaded) / dt;
      if (dt > 0.15 || ema === 0) {
        ema = ema === 0 ? inst : ema * 0.7 + inst * 0.3;
        lastLoaded = ev.loaded;
        lastAt = now;
      }
      onProgress({ loaded: ev.loaded, total: ev.lengthComputable ? ev.total : 0, rate: ema });
    };
    xhr.onload = () => {
      let data: unknown = {};
      try {
        data = xhr.responseText ? JSON.parse(xhr.responseText) : {};
      } catch {
        data = { raw: xhr.responseText };
      }
      if (xhr.status >= 200 && xhr.status < 300) {
        resolve(data as T);
      } else {
        const msg =
          typeof data === 'object' && data !== null && 'error' in data
            ? String((data as { error: unknown }).error)
            : `HTTP ${xhr.status}`;
        reject(new Error(msg));
      }
    };
    xhr.onerror = () => reject(new Error('Network error during upload'));
    xhr.onabort = () => reject(new DOMException('Upload cancelled', 'AbortError'));
    xhr.send(body);
  });
  return { promise, abort: () => xhr.abort() };
}

/** Human ETA like "2m 05s" / "45s"; empty when unknown. */
export function formatEta(remainingBytes: number, rateBps: number): string {
  if (!rateBps || rateBps <= 0 || remainingBytes <= 0 || !isFinite(remainingBytes / rateBps)) return '';
  const secs = Math.ceil(remainingBytes / rateBps);
  if (secs >= 3600) return `${Math.floor(secs / 3600)}h ${Math.floor((secs % 3600) / 60)}m`;
  if (secs >= 60) return `${Math.floor(secs / 60)}m ${String(secs % 60).padStart(2, '0')}s`;
  return `${secs}s`;
}

export function formatDurationMs(ms: number): string {
  const secs = Math.max(0, Math.round(ms / 1000));
  if (secs >= 3600) return `${Math.floor(secs / 3600)}h ${Math.floor((secs % 3600) / 60)}m`;
  if (secs >= 60) return `${Math.floor(secs / 60)}m ${String(secs % 60).padStart(2, '0')}s`;
  return `${secs}s`;
}

export function formatBytes(bytes: number): string {
  if (!bytes || bytes <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let idx = 0;
  let val = bytes;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return idx === 0 ? `${Math.round(val)} B` : `${val.toFixed(1)} ${units[idx]}`;
}

export function formatBps(bps: number): string {
  return `${formatBytes(bps)}/s`;
}

export function formatUptime(secs: number): string {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = secs % 60;
  if (d > 0) return `${d}d ${h}h ${m}m`;
  if (h > 0) return `${h}h ${m}m ${s}s`;
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
}

export function wsUrl(): string {
  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${proto}//${window.location.host}/api/ws`;
}
