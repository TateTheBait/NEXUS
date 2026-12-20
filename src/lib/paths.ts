export interface Crumb {
  label: string;
  path: string;
}

/** Server paths (SFTP and other remote storage) are POSIX: they start with "/". */
export const isPosix = (path: string) => path.startsWith("/");

function posixCrumbs(path: string): Crumb[] {
  const parts = path.split("/").filter(Boolean);
  const crumbs: Crumb[] = [{ label: "/", path: "/" }];
  let acc = "";
  for (const part of parts) {
    acc = `${acc}/${part}`;
    crumbs.push({ label: part, path: acc });
  }
  return crumbs;
}

/** Break a path (Windows drive, UNC share, or POSIX server path) into navigable breadcrumbs. */
export function breadcrumbs(path: string): Crumb[] {
  if (isPosix(path)) return posixCrumbs(path);
  const p = path.replace(/\//g, "\\");
  if (p.startsWith("\\\\")) {
    const parts = p.slice(2).split("\\").filter(Boolean);
    if (parts.length < 2) return [{ label: p, path: p }];
    const rootPath = `\\\\${parts[0]}\\${parts[1]}\\`;
    const crumbs: Crumb[] = [{ label: `\\\\${parts[0]}\\${parts[1]}`, path: rootPath }];
    let acc = rootPath;
    for (const part of parts.slice(2)) {
      acc = acc.endsWith("\\") ? acc + part : `${acc}\\${part}`;
      crumbs.push({ label: part, path: acc });
    }
    return crumbs;
  }
  const parts = p.split("\\").filter(Boolean);
  if (parts.length === 0) return [];
  const drive = parts[0]!;
  const crumbs: Crumb[] = [{ label: drive, path: `${drive}\\` }];
  let acc = `${drive}\\`;
  for (const part of parts.slice(1)) {
    acc = acc.endsWith("\\") ? acc + part : `${acc}\\${part}`;
    crumbs.push({ label: part, path: acc });
  }
  return crumbs;
}

export function baseName(path: string): string {
  const crumbs = breadcrumbs(path);
  return crumbs.length ? crumbs[crumbs.length - 1]!.label : path;
}

/** Parent folder path, or null at a drive, share or server root. Purely lexical. */
export function parentOf(path: string): string | null {
  const crumbs = breadcrumbs(path);
  return crumbs.length >= 2 ? crumbs[crumbs.length - 2]!.path : null;
}

/**
 * Whether two paths name the same location. Windows paths compare
 * case-insensitively; server paths are case-sensitive.
 */
export function samePath(a: string, b: string): boolean {
  if (isPosix(a) || isPosix(b)) return a.replace(/(.)\/$/, "$1") === b.replace(/(.)\/$/, "$1");
  return a.replace(/\\$/, "").toLowerCase() === b.replace(/\\$/, "").toLowerCase();
}

/** Root of the volume/share/server a path is on, for "same place?" decisions. */
export function volumeRoot(path: string): string {
  if (isPosix(path)) return "/";
  return (path.startsWith("\\\\") ? path.split("\\").slice(0, 4).join("\\") : path.slice(0, 2)).toLowerCase();
}
