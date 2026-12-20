export interface Crumb {
  label: string;
  path: string;
}

/** Break a Windows path (drive or UNC) into navigable breadcrumbs. */
export function breadcrumbs(path: string): Crumb[] {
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

/** Parent folder path, or null at a drive or share root. Purely lexical. */
export function parentOf(path: string): string | null {
  const crumbs = breadcrumbs(path);
  return crumbs.length >= 2 ? crumbs[crumbs.length - 2]!.path : null;
}
