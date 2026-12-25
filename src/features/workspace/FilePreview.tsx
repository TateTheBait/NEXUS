import { useQuery } from "@tanstack/react-query";
import { Loader2 } from "lucide-react";
import { useMemo, useState } from "react";
import { api } from "../../lib/ipc";
import type { Entry, FilePreviewData, NexusError } from "../../types/nexus";

/** Preview of one file: text/code/JSON or an image. Read-only; bounded reads in Rust. */
export function FilePreview({ providerId, entry, large = false }: { providerId: string; entry: Entry; large?: boolean }) {
  const [sheet, setSheet] = useState<string | undefined>(undefined);
  const q = useQuery({
    // Size and date in the key: a changed file is read again.
    queryKey: ["preview", providerId, entry.path, entry.size, entry.modified, sheet],
    queryFn: () => api.previewFile(providerId, entry.path, sheet),
    placeholderData: (prev) => prev,
    staleTime: 30_000,
    retry: false,
  });

  const text = q.data?.kind === "text" ? q.data : null;
  const shown = useMemo(() => {
    if (!text) return "";
    if (text.format === "json" && !text.truncated) {
      try {
        return JSON.stringify(JSON.parse(text.text), null, 2);
      } catch {
        return text.text; // not strict JSON (comments, JSON5): show as written
      }
    }
    return text.text;
  }, [text]);

  return (
    <section aria-label="Preview" className={large ? "" : "mb-4"}>
      {!large && <h4 className="mb-1 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">Preview</h4>}
      {q.isPending && (
        <div className="flex items-center gap-2 text-fg-3">
          <Loader2 size={12} className="animate-spin" aria-hidden /> Reading…
        </div>
      )}
      {q.isError && <p className="text-danger">{(q.error as unknown as NexusError).message ?? "The preview couldn't be read."}</p>}
      {q.data?.kind === "unsupported" && <p className="text-fg-3">{q.data.reason}</p>}
      {q.data?.kind === "image" && (
        <div className="flex justify-center rounded-[3px] border border-line bg-[repeating-conic-gradient(var(--bg-3)_0%_25%,var(--bg-2)_0%_50%)] bg-[length:16px_16px] p-1">
          <img src={`data:${q.data.mime};base64,${q.data.data}`} alt={`Preview of ${entry.name}`} className={`${large ? "max-h-[70vh]" : "max-h-64"} max-w-full object-contain`} />
        </div>
      )}
      {q.data?.kind === "media" && <MediaPreview key={q.data.url} media={q.data.media} url={q.data.url} name={entry.name} large={large} />}
      {q.data?.kind === "table" && <SheetPreview data={q.data} onSheet={setSheet} large={large} />}
      {text && (
        <>
          <pre
            className={`${large ? "max-h-[70vh]" : "max-h-80"} overflow-auto whitespace-pre-wrap break-words rounded-[3px] border border-line bg-bg-0 p-2 text-fg-1 ${
              text.format === "document" ? "font-sans text-[12px] leading-[1.55]" : "font-mono text-[11px] leading-[1.45]"
            }`}
          >
            {shown}
          </pre>
          {text.truncated && <p className="mt-1 text-[11px] text-fg-3">Showing the first 256 KB{text.format === "document" ? " of text" : ""}.</p>}
          {text.format === "document" && <p className="mt-1 text-[11px] text-fg-3">Text only; formatting, pictures and charts aren't shown.</p>}
        </>
      )}
    </section>
  );
}

/** PDF in the built-in viewer, video and audio in the built-in players; streamed by NEXUS. */
function MediaPreview({ media, url, name, large }: { media: "pdf" | "video" | "audio"; url: string; name: string; large: boolean }) {
  const [failed, setFailed] = useState(false);
  if (failed) {
    return <p className="text-fg-3">This {media === "audio" ? "audio" : "video"} format can't be played here (the built-in player supports MP4/H.264, WebM, MP3, WAV, FLAC, Ogg and AAC). Open it with its app instead.</p>;
  }
  if (media === "pdf") {
    return (
      <div className="flex flex-col gap-1">
        <iframe title={`Preview of ${name}`} src={url} className={`${large ? "h-[68vh]" : "h-[420px]"} w-full rounded-[3px] border border-line bg-white`} />
        <p className="text-[11px] text-fg-3">Scroll inside the page; the toolbar zooms and searches.</p>
      </div>
    );
  }
  if (media === "video") {
    return <video src={url} controls preload="metadata" className={`${large ? "max-h-[70vh]" : "max-h-72"} w-full rounded-[3px] border border-line bg-black`} onError={() => setFailed(true)} />;
  }
  return <audio src={url} controls preload="metadata" className="w-full" onError={() => setFailed(true)} />;
}

/** One worksheet as a grid, with a sheet picker. Column letters and row numbers as in Excel. */
function SheetPreview({ data, onSheet, large }: { data: Extract<FilePreviewData, { kind: "table" }>; onSheet: (s: string) => void; large: boolean }) {
  const cols = data.rows[0]?.length ?? 0;
  const letter = (i: number) => {
    let s = "";
    for (let n = i + 1; n > 0; n = Math.floor((n - 1) / 26)) s = String.fromCharCode(65 + ((n - 1) % 26)) + s;
    return s;
  };
  return (
    <div className="flex flex-col gap-1">
      {data.sheets.length > 1 && (
        <select aria-label="Worksheet" className="w-fit rounded-[3px] border border-line bg-bg-0 px-1.5 py-0.5 text-fg-1" value={data.sheet} onChange={(e) => onSheet(e.target.value)}>
          {data.sheets.map((s) => (
            <option key={s}>{s}</option>
          ))}
        </select>
      )}
      {data.rows.length === 0 ? (
        <p className="text-fg-3">This sheet is empty.</p>
      ) : (
        <div className={`${large ? "max-h-[66vh]" : "max-h-80"} overflow-auto rounded-[3px] border border-line`}>
          <table className="border-collapse text-[11px]">
            <thead className="sticky top-0 bg-bg-3 text-fg-3">
              <tr>
                <th className="border border-line px-1" />
                {Array.from({ length: cols }, (_, i) => (
                  <th key={i} className="border border-line px-1.5 font-normal">
                    {letter(i)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {data.rows.map((r, i) => (
                <tr key={i}>
                  <th className="sticky left-0 border border-line bg-bg-3 px-1 text-right font-normal text-fg-3">{i + 1}</th>
                  {r.map((c, j) => (
                    <td key={j} className="max-w-48 truncate border border-line px-1.5 py-0.5 text-fg-1" title={c}>
                      {c}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {data.truncated && <p className="text-[11px] text-fg-3">Showing the first 200 rows and 40 columns. Values are shown as stored; formulas aren't recalculated.</p>}
    </div>
  );
}
