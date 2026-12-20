const UNITS = ["B", "KB", "MB", "GB", "TB", "PB"];

/** Binary units (1 KB = 1024 B), matching Windows Explorer's convention. */
export function formatBytes(n: number | null | undefined, digits = 1): string {
  if (n == null || !Number.isFinite(n)) return "—";
  if (n < 1024) return `${n} B`;
  let v = n;
  let i = 0;
  while (v >= 1024 && i < UNITS.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v >= 100 ? 0 : digits)} ${UNITS[i]}`;
}

const dateFmt = new Intl.DateTimeFormat(undefined, {
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
});

export function formatDate(ms: number | null | undefined): string {
  if (ms == null) return "—";
  return dateFmt.format(new Date(ms));
}
