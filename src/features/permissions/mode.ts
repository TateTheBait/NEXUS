// Unix permission bits, as text and as octal.

export const WHO = ["Owner", "Group", "Others"] as const;
export const WHAT = ["Read", "Write", "Execute"] as const;

/** Bit for who (0 owner, 1 group, 2 others) and what (0 read, 1 write, 2 execute). */
export const bit = (who: number, what: number) => 1 << (8 - who * 3 - what);

/** "rwxr-xr-x" style, with setuid/setgid/sticky shown as s/S and t/T like `ls -l`. */
export function modeString(mode: number): string {
  const special = [0o4000, 0o2000, 0o1000];
  let out = "";
  for (let who = 0; who < 3; who++) {
    out += mode & bit(who, 0) ? "r" : "-";
    out += mode & bit(who, 1) ? "w" : "-";
    const x = !!(mode & bit(who, 2));
    if (mode & special[who]!) out += who === 2 ? (x ? "t" : "T") : x ? "s" : "S";
    else out += x ? "x" : "-";
  }
  return out;
}

export const octal = (mode: number) => (mode & 0o7777).toString(8).padStart(mode & 0o7000 ? 4 : 3, "0");

/** "644", "0755" → number; null if it isn't 3–4 octal digits. */
export function parseOctal(text: string): number | null {
  const t = text.trim();
  return /^[0-7]{3,4}$/.test(t) ? parseInt(t, 8) : null;
}
