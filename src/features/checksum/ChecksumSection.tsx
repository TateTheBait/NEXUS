import { listen } from "@tauri-apps/api/event";
import { CheckCircle2, Copy, Fingerprint, Loader2, Square, XCircle } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { btn } from "../../components/DialogHost";
import { IconButton } from "../../components/ui";
import { formatBytes } from "../../lib/format";
import { api } from "../../lib/ipc";
import { toast } from "../../stores/ui";
import type { ChecksumAlgo, ChecksumResult, Entry, NexusError } from "../../types/nexus";
import { ALGO_LABEL, compareExpected } from "./compare";

const ALGOS: ChecksumAlgo[] = ["sha256", "sha512", "sha1", "md5"];
const PREF = "nexus.checksum.algos";

function savedAlgos(): ChecksumAlgo[] {
  try {
    const v = JSON.parse(localStorage.getItem(PREF) ?? "null");
    if (Array.isArray(v)) {
      const ok = v.filter((a): a is ChecksumAlgo => ALGOS.includes(a));
      if (ok.length) return ok;
    }
  } catch {
    /* fall through */
  }
  return ["sha256"];
}

let seq = 0;

/** Calculate checksums of the selected file and compare one with a published value. */
export function ChecksumSection({ providerId, entry }: { providerId: string; entry: Entry }) {
  const [algos, setAlgos] = useState<ChecksumAlgo[]>(savedAlgos);
  const [token, setToken] = useState<string | null>(null);
  const [progress, setProgress] = useState<{ read: number; total: number } | null>(null);
  const [result, setResult] = useState<ChecksumResult | null>(null);
  const [error, setError] = useState<NexusError | null>(null);
  const [expected, setExpected] = useState("");
  const tokenRef = useRef<string | null>(null);

  // A different file (or a changed one) starts over; a running calculation is stopped.
  const key = `${providerId}|${entry.path}|${entry.size}|${entry.modified}`;
  useEffect(() => {
    setResult(null);
    setError(null);
    setProgress(null);
    return () => {
      if (tokenRef.current) api.checksumCancel(tokenRef.current).catch(() => {});
      tokenRef.current = null;
      setToken(null);
    };
  }, [key]);

  useEffect(() => {
    if (!token) return;
    const un = listen<{ token: string; read: number; total: number }>("checksum://progress", (ev) => {
      if (ev.payload.token === token) setProgress({ read: ev.payload.read, total: ev.payload.total });
    });
    return () => void un.then((f) => f());
  }, [token]);

  const toggle = (a: ChecksumAlgo) => {
    const next = algos.includes(a) ? algos.filter((x) => x !== a) : ALGOS.filter((x) => x === a || algos.includes(x));
    setAlgos(next);
    if (next.length) localStorage.setItem(PREF, JSON.stringify(next));
  };

  const run = async () => {
    const t = `ck-${Date.now().toString(36)}-${seq++}`;
    tokenRef.current = t;
    setToken(t);
    setResult(null);
    setError(null);
    setProgress(null);
    try {
      const r = await api.checksumFile(providerId, entry.path, algos, t);
      if (tokenRef.current === t) setResult(r);
    } catch (e) {
      if (tokenRef.current === t) setError(e as NexusError);
    } finally {
      if (tokenRef.current === t) {
        tokenRef.current = null;
        setToken(null);
      }
    }
  };

  const copy = (hex: string, label: string) =>
    navigator.clipboard.writeText(hex).then(
      () => toast({ tone: "success", title: `${label} copied` }),
      () => toast({ tone: "error", title: "Couldn't copy to the clipboard" }),
    );

  const cmp = result ? compareExpected(expected, result.sums) : null;
  const pct = progress && progress.total > 0 ? Math.min(100, Math.round((progress.read / progress.total) * 100)) : 0;

  return (
    <section aria-label="Checksums" className="mt-3 border-t border-line pt-3">
      <h4 className="mb-1.5 flex items-center gap-1.5 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">
        <Fingerprint size={12} aria-hidden /> Checksums
      </h4>
      <div className="mb-2 flex flex-wrap items-center gap-x-3 gap-y-1">
        {ALGOS.map((a) => (
          <label key={a} className="flex items-center gap-1 text-fg-2">
            <input type="checkbox" className="accent-[var(--accent)]" checked={algos.includes(a)} disabled={!!token} onChange={() => toggle(a)} />
            {ALGO_LABEL[a]}
          </label>
        ))}
      </div>
      {token ? (
        <div className="flex items-center gap-2">
          <Loader2 size={13} className="shrink-0 animate-spin text-accent-text" aria-hidden />
          <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-bg-3" role="progressbar" aria-label="Checksum progress" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100}>
            <div className="h-full bg-accent transition-[width]" style={{ width: `${pct}%` }} />
          </div>
          <span className="w-24 shrink-0 text-right text-[11px] text-fg-3">{progress ? `${formatBytes(progress.read)} of ${formatBytes(progress.total)}` : "Starting…"}</span>
          <button type="button" className={`${btn.secondary} flex items-center gap-1`} onClick={() => api.checksumCancel(token)}>
            <Square size={10} /> Stop
          </button>
        </div>
      ) : (
        <button type="button" className={btn.secondary} disabled={!algos.length || entry.onlineOnly} onClick={run} title={entry.onlineOnly ? "Stored online only; reading it would download it" : undefined}>
          {result ? "Calculate again" : "Calculate"}
        </button>
      )}
      {entry.onlineOnly && !result && <p className="mt-1.5 text-[11.5px] text-fg-3">Stored online only. Make it available offline first; reading it here would download it.</p>}
      {error && error.kind !== "cancelled" && (
        <p role="alert" className="mt-2 text-danger">
          {error.message} {error.hint}
        </p>
      )}
      {error?.kind === "cancelled" && <p className="mt-2 text-fg-3">Stopped.</p>}
      {result && (
        <>
          <dl className="mt-2 flex flex-col gap-1.5">
            {result.sums.map((s) => (
              <div key={s.algo}>
                <dt className="flex items-center justify-between text-[11px] text-fg-3">
                  {ALGO_LABEL[s.algo]}
                  {(s.algo === "md5" || s.algo === "sha1") && <span className="text-[10.5px]">for comparing only, not tamper-proof</span>}
                </dt>
                <dd className="flex items-start gap-1">
                  <code className={`min-w-0 flex-1 select-text break-all font-mono text-[11px] ${cmp && "algo" in cmp && cmp.algo === s.algo ? (cmp.kind === "match" ? "text-success" : cmp.kind === "mismatch" ? "text-danger" : "text-fg-1") : "text-fg-1"}`}>
                    {s.hex}
                  </code>
                  <IconButton label={`Copy ${ALGO_LABEL[s.algo]}`} onClick={() => copy(s.hex, ALGO_LABEL[s.algo])}>
                    <Copy size={12} />
                  </IconButton>
                </dd>
              </div>
            ))}
          </dl>
          <label className="mt-2 block text-[11px] text-fg-3" htmlFor="checksum-expected">
            Compare with a published checksum
          </label>
          <input
            id="checksum-expected"
            className="mt-0.5 w-full rounded-[3px] border border-field bg-bg-0 px-2 py-1 font-mono text-[11px] text-fg-1 outline-none placeholder:text-fg-3 focus:border-accent"
            placeholder="Paste a hash or a line like “hash  file.zip”"
            value={expected}
            onChange={(e) => setExpected(e.target.value)}
            spellCheck={false}
          />
          {cmp && (
            <p className="mt-1 flex items-center gap-1 text-[11.5px]" aria-live="polite">
              {cmp.kind === "match" && (
                <>
                  <CheckCircle2 size={13} className="text-success" /> <span className="text-success">{ALGO_LABEL[cmp.algo]} matches.</span>
                </>
              )}
              {cmp.kind === "mismatch" && (
                <>
                  <XCircle size={13} className="text-danger" /> <span className="text-danger">{ALGO_LABEL[cmp.algo]} does not match. The file differs from the one published.</span>
                </>
              )}
              {cmp.kind === "missing" && <span className="text-fg-2">That looks like {ALGO_LABEL[cmp.algo]}. Tick it above and calculate again.</span>}
              {cmp.kind === "unrecognized" && <span className="text-fg-3">No MD5, SHA-1, SHA-256 or SHA-512 value found in that text.</span>}
            </p>
          )}
        </>
      )}
    </section>
  );
}
