import { useQuery } from "@tanstack/react-query";
import { Loader2 } from "lucide-react";
import { useMemo, useState } from "react";
import { api } from "../../lib/ipc";
import type { Entry, NexusError } from "../../types/nexus";

/** Preview of one file: text/code/JSON or an image. Read-only; bounded reads in Rust. */
export function FilePreview({ providerId, entry }: { providerId: string; entry: Entry }) {
  const q = useQuery({
    // Size and date in the key: a changed file is read again.
    queryKey: ["preview", providerId, entry.path, entry.size, entry.modified],
    queryFn: () => api.previewFile(providerId, entry.path),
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
    <section aria-label="Preview" className="mb-4">
      <h4 className="mb-1 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">Preview</h4>
      {q.isPending && (
        <div className="flex items-center gap-2 text-fg-3">
          <Loader2 size={12} className="animate-spin" aria-hidden /> Reading…
        </div>
      )}
      {q.isError && <p className="text-danger">{(q.error as unknown as NexusError).message ?? "The preview couldn't be read."}</p>}
      {q.data?.kind === "unsupported" && <p className="text-fg-3">{q.data.reason}</p>}
      {q.data?.kind === "image" && (
        <div className="flex justify-center rounded-[3px] border border-line bg-[repeating-conic-gradient(var(--bg-3)_0%_25%,var(--bg-2)_0%_50%)] bg-[length:16px_16px] p-1">
          <img src={`data:${q.data.mime};base64,${q.data.data}`} alt={`Preview of ${entry.name}`} className="max-h-64 max-w-full object-contain" />
        </div>
      )}
      {q.data?.kind === "media" && <MediaPreview key={q.data.url} media={q.data.media} url={q.data.url} name={entry.name} />}
      {text && (
        <>
          <pre className="max-h-80 overflow-auto whitespace-pre-wrap break-words rounded-[3px] border border-line bg-bg-0 p-2 font-mono text-[11px] leading-[1.45] text-fg-1">{shown}</pre>
          {text.truncated && <p className="mt-1 text-[11px] text-fg-3">Showing the first 256 KB.</p>}
        </>
      )}
    </section>
  );
}

/** PDF in the built-in viewer, video and audio in the built-in players; streamed by NEXUS. */
function MediaPreview({ media, url, name }: { media: "pdf" | "video" | "audio"; url: string; name: string }) {
  const [failed, setFailed] = useState(false);
  if (failed) {
    return <p className="text-fg-3">This {media === "audio" ? "audio" : "video"} format can't be played here (the built-in player supports MP4/H.264, WebM, MP3, WAV, FLAC, Ogg and AAC). Open it with its app instead.</p>;
  }
  if (media === "pdf") {
    return (
      <div className="flex flex-col gap-1">
        <iframe title={`Preview of ${name}`} src={url} className="h-[420px] w-full rounded-[3px] border border-line bg-white" />
        <p className="text-[11px] text-fg-3">Scroll inside the page; the toolbar zooms and searches.</p>
      </div>
    );
  }
  if (media === "video") {
    return <video src={url} controls preload="metadata" className="max-h-72 w-full rounded-[3px] border border-line bg-black" onError={() => setFailed(true)} />;
  }
  return <audio src={url} controls preload="metadata" className="w-full" onError={() => setFailed(true)} />;
}
