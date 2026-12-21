import { useQuery } from "@tanstack/react-query";
import { useWorkspace } from "../stores/workspace";
import { isContainer, type Entry } from "../types/nexus";
import { api } from "./ipc";

/** Must match PER_FILE in src-tauri/src/shell_icon.rs. */
const PER_FILE = new Set(["exe", "lnk", "ico", "url", "cpl", "msc", "scr", "appref-ms", "cur", "ani"]);
const extOf = (name: string) => {
  const i = name.lastIndexOf(".");
  return i > 0 ? name.slice(i + 1).toLowerCase() : "";
};

/** Size bucket the backend serves: 16, 32 or 256 (jumbo, may come back as 48). */
export const iconBucket = (px: number) => (px <= 16 ? 16 : px <= 32 ? 32 : 256);

/** Cache key mirroring the backend's choice of file or type icon. */
export function iconKey(providerId: string, entry: Pick<Entry, "path" | "name" | "kind">, isDir: boolean): string {
  const local = providerId === "local";
  const real = local || providerId.startsWith("smb:");
  if (isDir) return local ? `dir:${entry.path.toLowerCase()}` : "folder";
  const ext = extOf(entry.name);
  return real && PER_FILE.has(ext) ? `file:${entry.path.toLowerCase()}` : `ext:${ext}`;
}

/** Object URL of the Windows icon for an entry, or null (use the built-in icon). */
export function useSystemIcon(providerId: string | undefined, entry: Entry, px: number): string | null {
  const enabled = useWorkspace((s) => s.systemIcons) && !!providerId && entry.kind !== "link";
  const isDir = isContainer(entry);
  const bucket = iconBucket(px);
  const q = useQuery({
    queryKey: ["sysicon", providerId && iconKey(providerId, entry, isDir), bucket],
    queryFn: async () => {
      const buf = await api.systemIcon(providerId!, entry.path, isDir, bucket);
      return buf.byteLength ? URL.createObjectURL(new Blob([buf], { type: "image/png" })) : null;
    },
    enabled,
    staleTime: Infinity,
    gcTime: Infinity,
    retry: false,
  });
  return enabled ? (q.data ?? null) : null;
}

// ---- Thumbnails ----------------------------------------------------------------

const THUMB_EXT = new Set(["png", "jpg", "jpeg", "jfif", "gif", "webp", "bmp", "ico", "avif", "svg"]);
export const canThumbnail = (e: Entry) => e.kind === "file" && !e.onlineOnly && THUMB_EXT.has(extOf(e.name)) && (e.size ?? 0) <= 20 * 1024 * 1024;

// At most a few images are read and decoded at once, so scrolling stays smooth.
let running = 0;
const waiting: (() => void)[] = [];
async function limited<T>(fn: () => Promise<T>): Promise<T> {
  if (running >= 3) await new Promise<void>((r) => waiting.push(r));
  running++;
  try {
    return await fn();
  } finally {
    running--;
    waiting.shift()?.();
  }
}

async function makeThumb(providerId: string, entry: Entry, px: number): Promise<string | null> {
  const buf = await api.readImage(providerId, entry.path);
  const ext = extOf(entry.name);
  const type = ext === "svg" ? "image/svg+xml" : "application/octet-stream";
  const blob = new Blob([buf], { type });
  // SVG is shown as is (scripts in it never run inside <img>).
  if (ext === "svg") return URL.createObjectURL(blob);
  const bmp = await createImageBitmap(blob);
  try {
    const scale = Math.min(1, px / Math.max(bmp.width, bmp.height));
    const w = Math.max(1, Math.round(bmp.width * scale));
    const h = Math.max(1, Math.round(bmp.height * scale));
    const canvas = new OffscreenCanvas(w, h);
    const ctx = canvas.getContext("2d")!;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(bmp, 0, 0, w, h);
    const out = await canvas.convertToBlob({ type: "image/webp", quality: 0.85 });
    return URL.createObjectURL(out);
  } finally {
    bmp.close();
  }
}

/** A small thumbnail of an image file (any provider), or null while loading / if it can't be read. */
export function useThumbnail(providerId: string, entry: Entry, px: number, enabled: boolean): { url: string | null; failed: boolean } {
  const on = enabled && canThumbnail(entry);
  const q = useQuery({
    queryKey: ["thumb", providerId, entry.path, entry.size, entry.modified, px],
    queryFn: () => limited(() => makeThumb(providerId, entry, px)),
    enabled: on,
    staleTime: Infinity,
    gcTime: 10 * 60_000,
    retry: false,
  });
  return { url: on ? (q.data ?? null) : null, failed: q.isError };
}
