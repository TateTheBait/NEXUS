// Browser demo only: answers the same commands as the Rust backend, from the
// in-memory sample files. Anything that needs a real PC or server says so;
// a real host is never contacted and never shown as connected.
import type {
  AnalyzedFile, ArchiveInfo, AutomationPlan, AutomationRule, AutomationRun, Bookmark, Capability, CapabilitySet, CategoryTotal, ChecksumAlgo, CompareRow, CompareSide,
  ConnectionProfile, ConnectionState, ConnectOutcome, ConnStatus, DuplicateReport, FileCategory, FilePreviewData, HostKeyInfo, NexusError, ScanProgress, SearchHit, SearchKind, SearchUpdate, Support, TestReport, TreeNode, UnixPermissions, Volume,
} from "../types/nexus";
import { baseName } from "../lib/paths";
import { isFinished, type UndoInfo, type UndoState } from "../types/nexus";
import { buildSample, DEMO_CODE, DEMO_ZIP_PASSWORD, HOME } from "./data";
import { digest, drawPicture, toneWav } from "./media";
import { DemoTransfers } from "./transfers";
import { extOf, fail, isWithin, makeNode, Space, totals, walk, type DemoNode } from "./vfs";

const GB = 1024 ** 3;
const DESKTOP_ONLY = "This is the browser demo. It needs the installed NEXUS app.";
const desktopOnly = (what: string) => fail("unsupported", what, DESKTOP_ONLY);
type Args = Record<string, any>;

const CATEGORIES: Record<Exclude<FileCategory, "other">, string> = {
  video: "mp4 mkv mov avi wmv webm m4v flv mpg mpeg",
  images: "jpg jpeg png gif bmp webp tif tiff heic raw psd svg ico avif",
  audio: "mp3 wav flac aac ogg m4a wma opus aiff mid",
  documents: "pdf doc docx xls xlsx ppt pptx odt ods odp txt rtf md csv epub",
  archives: "zip 7z rar tar gz tgz bz2 xz zst cab",
  code: "rs ts tsx js jsx py c h cpp hpp cs java go rb php html css json toml yaml yml xml lua sh ps1 sql",
  programs: "exe dll msi sys appx msix pak bin dat so dylib",
  disk_images: "iso img vhd vhdx vmdk qcow2 wim esd",
};
const categoryOf = (name: string): FileCategory => (Object.entries(CATEGORIES).find(([, x]) => x.split(" ").includes(extOf(name)))?.[0] as FileCategory) ?? "other";

/** Words (all must appear) or a wildcard pattern for the whole name. */
export function matcher(query: string, matchCase: boolean): (name: string) => boolean {
  const q = matchCase ? query.trim() : query.trim().toLowerCase();
  const fold = (s: string) => (matchCase ? s : s.toLowerCase());
  if (!q) return () => true;
  if (/[*?]/.test(q)) {
    const re = new RegExp(`^${q.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, "[^]*").replace(/\?/g, "[^]")}$`, "u");
    return (n) => re.test(fold(n));
  }
  const words = q.split(/\s+/);
  return (n) => words.every((w) => fold(n).includes(w));
}

const sameContents = (a: DemoNode, b: DemoNode) => a.size === b.size && (a.text != null && b.text != null ? a.text === b.text : a.tag === b.tag);

// ---- Capabilities ----
const ok: Support = { level: "native" };
const via = (note: string): Support => ({ level: "managed", note });
const no = (reason: string): Support => ({ level: "unsupported", reason });
const ALL: Capability[] = ["list_directory", "metadata_retrieval", "create_directory", "read_file", "write_file", "upload", "download", "copy", "move", "rename", "delete", "search", "recursive_scan", "file_preview", "file_watching", "permissions", "symbolic_links", "checksums", "version_history", "quota_information", "server_side_copy", "atomic_operations", "metadata_modification", "resumable_transfers"];
function capabilities(kind: "local" | "smb" | "sftp" | "webdav" | "ftp" | "s3" | "archive", recycle: boolean, fat: boolean, readOnly = false): CapabilitySet {
  const over: Partial<Record<Capability, Support>> = {
    list_directory: ok,
    metadata_retrieval: ok,
    create_directory: ok,
    rename: ok,
    read_file: via("Previews of text, pictures and sounds."),
    file_preview: via("Text, code, Office text, spreadsheets, pictures and sounds."),
    write_file: no("Editing needs an editor on your PC, so it is only in the installed app."),
    copy: via("Through the transfer queue: copy, verify, then rename into place."),
    move: via("Instant on the same drive; elsewhere NEXUS copies, verifies, then deletes the source."),
    delete: recycle ? ok : via("There is no Recycle Bin here, so deleting is permanent. NEXUS asks first."),
    search: via("By name, or by text inside files, in a folder and everything below it (F3)."),
    recursive_scan: via("Analyze storage: folder sizes, largest files, file types and duplicates."),
    file_watching: via("Open folders refresh when something changes them."),
    checksums: via("SHA-256, SHA-512, SHA-1 and MD5, for sample files that have real contents."),
    symbolic_links: no("The sample files contain no links."),
    version_history: no("This storage keeps no file versions that NEXUS can read."),
    resumable_transfers: no("Not simulated in the browser demo."),
    server_side_copy: no("Copies pass through NEXUS."),
    atomic_operations: ok,
    quota_information: ok,
    upload: no("Files here are used directly, like a drive. Use Copy or Move instead."),
    download: no("Files here are used directly, like a drive. Use Copy or Move instead."),
    permissions: fat ? no("exFAT has no file permissions.") : via("Properties shows the owner and who has access."),
    metadata_modification: via("Read-only and hidden can be changed in Properties."),
  };
  if (kind === "sftp") {
    over.upload = over.download = via("Copy between this server and other storage.");
    over.permissions = via("Properties shows and changes Unix permissions.");
    over.metadata_modification = via("Unix permissions can be changed in Properties.");
  }
  if (kind === "webdav" || kind === "ftp") {
    over.upload = over.download = via("Copy between this server and other storage.");
    over.permissions = no("Neither basic WebDAV nor FTP has a standard way to show or change permissions.");
    over.metadata_modification = no("Not offered for this kind of server.");
  }
  if (kind === "s3") {
    over.list_directory = via("Buckets hold objects, not folders. NEXUS shows the parts of a name between slashes as folders.");
    over.rename = via("S3 can't rename. The server copies every object, NEXUS checks the copies, then deletes the originals.");
    over.upload = over.download = via("Copy between this storage and other storage.");
    over.permissions = no("Access is set for buckets and keys on the provider's website.");
    over.metadata_modification = no("An object's date is the time it was stored.");
    over.quota_information = no("S3 doesn't report free space.");
  }
  if (kind === "archive") {
    for (const c of ["move", "write_file", "metadata_modification", "permissions", "file_watching", "quota_information"] as const) over[c] = no("Not available inside archives.");
    for (const c of ["create_directory", "rename", "delete", "upload"] as const) over[c] = readOnly ? no("NEXUS can change ZIP archives, but not other kinds.") : via("NEXUS writes a new archive, checks it, then puts it in place of the old one.");
  }
  return Object.fromEntries(ALL.map((c) => [c, over[c]!])) as CapabilitySet;
}

interface ScanNode {
  id: number;
  name: string;
  path: string;
  isDir: boolean;
  size: number;
  files: number;
  dirs: number;
  modified: number;
  parent: ScanNode | null;
  kids: ScanNode[];
  node: DemoNode;
  gone: boolean;
}
interface Scan {
  id: number;
  providerId: string;
  root: string;
  nodes: ScanNode[];
  started: number;
  took: number;
  cancelled: boolean;
  dup: DuplicateReport;
  dupStart: number;
}

export function createBackend(emit: (event: string, payload: unknown) => void, pace = 1) {
  const sample = buildSample();
  const { local, servers } = sample;
  const connections = sample.connections;
  const connected = new Set<number>();
  const trusted = new Set<number>();
  const status = new Map<number, { status: ConnStatus; detail: string | null }>();
  const archives = new Map<string, { info: ArchiveInfo; space: Space; password?: string; source: DemoNode }>();
  let seq = 100;
  const id = () => ++seq;

  // ---- Where things are ----
  const space = (providerId: string): Space => {
    if (providerId === "local") return local;
    const a = archives.get(providerId);
    if (a) return a.space;
    if (providerId.startsWith("archive:")) throw fail("not_connected", "This archive is closed.", "Open the archive file again from its folder.");
    const n = Number(providerId.split(":")[1]);
    const s = servers.get(n);
    if (!s || !connected.has(n)) throw fail("not_connected", providerId.startsWith("smb:") ? "This share is not connected." : "This server is not connected.", "Connect to it from Remote & Cloud in the sidebar, or press Connect here.");
    return s;
  };
  const writable = (providerId: string) => {
    const s = space(providerId);
    if (s.readOnly) throw fail("unsupported", "Only ZIP archives can be changed. Extract the files to change them.");
    return s;
  };
  const readable = (providerId: string, n: DemoNode) => !n.locked || !!archives.get(providerId)?.info.passwordSet;

  // ---- Folder watching ----
  const watches = new Map<number, { space: Space; path: string; timer?: ReturnType<typeof setTimeout> }>();
  const changed = (dir: DemoNode | null) => {
    if (!dir) return;
    for (const [wid, w] of watches) {
      let watched: DemoNode | null = null;
      try {
        watched = w.space.find(w.path);
      } catch {
        /* no longer there */
      }
      if (watched !== dir) continue;
      clearTimeout(w.timer);
      w.timer = setTimeout(() => emit("folder://changed", wid), 200);
    }
  };
  // ---- Undo ----
  type Folders = { providerId: string; path: string }[];
  /** Runs one step and gives the step that reverses it; transfers add theirs when they finish. */
  type Step = () => { jobId: number | null; folders: Folders; opposite: Step | null };
  type Undoable = { info: UndoInfo; run: Step | ((back: boolean) => number) };
  const lists = { undo: [] as Undoable[], redo: [] as Undoable[] };
  let epoch = 0;
  const undoState = (): UndoState => ({ undo: lists.undo[lists.undo.length - 1]?.info ?? null, redo: lists.redo[lists.redo.length - 1]?.info ?? null });
  const what = (names: string[]) => (names.length === 1 ? `"${names[0]}"` : `${names.length} items`);
  const list = (to: "undo" | "redo", label: string, note: string | null, run: Undoable["run"]) => {
    lists[to].push({ info: { id: id(), label, note }, run });
    emit("undo://changed", undoState());
  };
  const undoable = (label: string, note: string | null, run: Undoable["run"]) => {
    epoch++;
    lists.redo = [];
    list("undo", label, note, run);
  };
  const here = (providerId: string, s: Space, d: DemoNode): Folders => [{ providerId, path: s.pathOf(d) }];
  const step = (which: "undo" | "redo", itemId: number) => {
    const top = lists[which][lists[which].length - 1];
    if (top?.info.id !== itemId) throw fail("not_found", "Something else was done since. Try again to see what is next.");
    const back = which === "undo";
    const { label } = top!.info;
    const r = top!.run.length ? { jobId: (top!.run as (back: boolean) => number)(back), folders: [], opposite: null } : (top!.run as Step)();
    lists[which].pop();
    if (r.opposite) list(back ? "redo" : "undo", label, null, r.opposite);
    else emit("undo://changed", undoState());
    return { label, jobId: r.jobId, folders: r.folders, problem: null };
  };

  const transfers = new DemoTransfers(space, emit, changed, readable, pace, (rec, kind, again) => {
    const many = rec.replaced === 1 ? "a file" : `${rec.replaced} files`;
    const note =
      kind === "copy"
        ? `The copies are deleted for good; the originals stay. A copy is kept if it was changed, or if its original was changed or is gone.${rec.replaced ? ` This copy replaced ${many}, which can't be restored, so what is there now stays.` : ""}`
        : rec.replaced
          ? `This move replaced ${many}. Undoing moves yours back, but what was replaced can't be restored.`
          : null;
    const next = ({ move: "move_back", copy: "remove_copies", remove: "copy_again" } as const)[kind as "move" | "copy" | "remove"];
    const label = again?.label ?? `${kind} of ${what(rec.job.sources.map(baseName))}`;
    const run = (back: boolean) => transfers.replay({ what: next, rec, back, label, epoch });
    if (!again) undoable(label, note, run);
    else if (!again.back) list("undo", label, note, run);
    else if (again.epoch === epoch) list("redo", label, note, run);
  });

  // ---- Bookmarks, layouts, rules ----
  const known = [["home", "Home", HOME], ...["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos"].map((n) => [n.toLowerCase(), n, `${HOME}\\${n}`])] as [string, string, string][];
  const defaultMark = ([d, label, path]: [string, string, string], position: number): Bookmark => ({ id: id(), providerId: "local", path, label, position, defaultId: d });
  let bookmarks: Bookmark[] = [...known.map(defaultMark), { id: id(), providerId: "local", path: "D:\\Projects\\Website", label: "Website project", position: known.length, defaultId: null }];
  const renumber = () => bookmarks.forEach((b, i) => (b.position = i));
  const mark = (bid: number) => bookmarks.find((b) => b.id === bid) ?? (() => { throw fail("not_found", "That bookmark no longer exists."); })();
  const layouts = new Map<string, { data: string; updatedAt: number }>();
  let searches = sample.searches;
  let rules = sample.rules;

  // ---- Connections ----
  const providerIdOf = (c: ConnectionProfile) => `${c.protocol === "ftps" ? "ftp" : c.protocol}:${c.id}`;
  /** One of the built-in sample servers, still pointing at its sample host. */
  const sampleServer = (c: ConnectionProfile) => servers.has(c.id) && /^(https:\/\/)?[a-z]+\.example(\/|$)/.test(c.host);
  const unreachable = (c: ConnectionProfile): NexusError => fail("connection_failed", `"${c.host}" wasn't contacted.`, "The browser demo can't reach real servers. Try one of the sample connections, or install NEXUS.");
  const connection = (cid: number) => connections.find((c) => c.id === cid) ?? (() => { throw fail("not_found", "This connection no longer exists."); })();
  const state = (c: ConnectionProfile): ConnectionState => {
    const st = connected.has(c.id) ? { status: "connected" as const, detail: null } : (status.get(c.id) ?? { status: "disconnected" as const, detail: null });
    return { ...c, providerId: providerIdOf(c), connected: connected.has(c.id), hasSavedSecret: false, status: st.status, statusDetail: st.detail };
  };
  const setStatus = (cid: number, s: ConnStatus, detail: string | null = null) => {
    status.set(cid, { status: s, detail });
    emit("connections://changed", null);
  };
  const hostKey = (c: ConnectionProfile): HostKeyInfo => ({ host: c.host, port: c.port, algorithm: "ssh-ed25519", fingerprint: `SHA256:DemoKeyNotReal${"0".repeat(28)}${c.id}`, previousFingerprint: null });
  const connectedOutcome = (c: ConnectionProfile): ConnectOutcome => {
    const smb = c.protocol === "smb";
    return { status: "connected", providerId: providerIdOf(c), home: smb ? "\\\\nas.example\\media\\" : "/", startPath: smb ? "\\\\nas.example\\media\\" : (c.startPath ?? "/") };
  };
  const questions = new Map<number, (a: string[] | null) => void>();
  const connect = async (cid: number): Promise<ConnectOutcome> => {
    const c = connection(cid);
    if (connected.has(cid)) return connectedOutcome(c);
    setStatus(cid, "connecting");
    if (pace) await new Promise((r) => setTimeout(r, 500 * pace));
    if (!sampleServer(c)) {
      const e = unreachable(c);
      setStatus(cid, "unavailable", e.message);
      throw e;
    }
    if (c.protocol === "sftp" && !trusted.has(cid)) {
      setStatus(cid, "disconnected");
      return { status: "host_key_unknown", key: hostKey(c) };
    }
    if (cid === 3) {
      const requestId = id();
      const answer = new Promise<string[] | null>((r) => questions.set(requestId, r));
      emit("connections://prompt", { requestId, connectionId: cid, connectionName: c.name, name: "", instructions: `Demo: no authenticator app needed. The code is ${DEMO_CODE}.`, prompts: [{ text: "Verification code:", echo: true }] });
      const a = await answer;
      if (a?.[0]?.trim() !== DEMO_CODE) {
        const e = a ? fail("authentication_failed", "The server didn't accept the answers.", `In this demo the code is ${DEMO_CODE}.`) : fail("cancelled", "The sign-in was cancelled.");
        setStatus(cid, a ? "auth_required" : "disconnected", a ? e.message : null);
        throw e;
      }
    }
    connected.add(cid);
    c.lastConnectedAt = Date.now();
    setStatus(cid, "connected");
    return connectedOutcome(c);
  };

  // ---- Compare ----
  const compare = (ls: Space, l: DemoNode, rs: Space, r: DemoNode, content: boolean) => {
    const rows: CompareRow[] = [];
    let folders = 0;
    let files = 0;
    const ci = ls.windows || rs.windows;
    const side = (n?: DemoNode): CompareSide | null => (n ? { isDir: n.dir, size: n.dir ? null : n.size, modified: n.modified } : null);
    const visit = (a: DemoNode, b: DemoNode, rel: string) => {
      folders++;
      const pairs = new Map<string, [DemoNode?, DemoNode?]>();
      for (const [i, n] of [a, b].entries()) for (const k of n.children.values()) {
        const key = ci ? k.name.toLowerCase() : k.name;
        const p = pairs.get(key) ?? [];
        p[i as 0 | 1] = k;
        pairs.set(key, p);
      }
      for (const [, [x, y]] of [...pairs].sort(([p], [q]) => (p < q ? -1 : 1))) {
        const path = (rel ? `${rel}/` : "") + (x ?? y)!.name;
        const push = (diff: CompareRow["diff"], note: string | null = null) => rows.push({ rel: path, diff, left: side(x), right: side(y), note });
        if (x?.dir && y?.dir) {
          visit(x, y, path);
          continue;
        }
        if (!(x ?? y)!.dir) files++;
        if (!y) push("left_only");
        else if (!x) push("right_only");
        else if (x.dir !== y.dir) push("kind_mismatch", "A file on one side and a folder on the other.");
        else {
          const newer = Math.abs(x.modified - y.modified) > 2000 ? (x.modified > y.modified ? "left_newer" : "right_newer") : null;
          if (x.size !== y.size) push(newer ?? "different", "Different sizes.");
          else if (!content) push(newer ?? "same", newer ? "Same size, different times." : null);
          else if (sameContents(x, y)) push("same", newer ? "Same bytes; only the times differ." : null);
          else push(newer ?? "different", "Same size, different bytes.");
        }
      }
    };
    visit(l, r, "");
    return { rows, folders, files };
  };
  const compares = new Map<number, ReturnType<typeof compare>>();

  // ---- Search ----
  const found = new Map<number, SearchUpdate>();
  const search = (providerId: string, path: string, o: { query: string; matchCase: boolean; kind: SearchKind; content?: string }) => {
    const s = space(providerId);
    const root = s.getDir(path);
    const byName = matcher(o.query, o.matchCase);
    const fold = (t: string) => (o.matchCase ? t : t.toLowerCase());
    const needle = o.content ? fold(o.content) : null;
    const u: SearchUpdate = { id: id(), status: "completed", folders: 0, items: 0, unreadable: 0, filesRead: 0, filesSkipped: 0, current: null, elapsedMs: 0, error: null, total: 0, hits: [] };
    const t0 = performance.now();
    for (const n of walk(root)) {
      if (n.dir) u.folders++;
      if (n === root) continue;
      u.items++;
      if (!byName(n.name) || (o.kind === "files" && n.dir) || (o.kind === "folders" && !n.dir)) continue;
      const hit: SearchHit = { path: s.pathOf(n), name: n.name, isDir: n.dir, isLink: false, size: n.dir ? null : n.size, modified: n.modified };
      if (needle) {
        if (n.dir) continue;
        if (n.text == null || !readable(providerId, n)) {
          u.filesSkipped++;
          continue;
        }
        u.filesRead++;
        const lines = n.text.split("\n");
        const at = lines.flatMap((x, i) => (fold(x).includes(needle) ? [i] : []));
        if (!at.length) continue;
        Object.assign(hit, { line: at[0]! + 1, snippet: lines[at[0]!]!.trim().slice(0, 160), matches: at.length });
      }
      u.hits.push(hit);
    }
    u.elapsedMs = Math.round(performance.now() - t0);
    u.total = u.hits.length;
    found.set(u.id, u);
    return u.id;
  };

  // ---- Storage analysis ----
  const scans = new Map<number, Scan>();
  const noDup = (minSize = 0): DuplicateReport => ({ status: "not_started", minSize, candidateFiles: 0, hashedBytes: 0, totalBytes: 0, skippedRemoteOnly: 0, unreadable: 0, groups: [], reclaimableBytes: 0 });
  const scan = (sid: number) => scans.get(sid) ?? (() => { throw fail("not_found", "This analysis no longer exists. Scan again."); })();
  const scanProgress = (s: Scan): ScanProgress => {
    const elapsed = Date.now() - s.started;
    const part = s.cancelled ? 0 : Math.min(1, s.took ? elapsed / s.took : 1);
    const root = s.nodes[0]!;
    return {
      id: s.id, providerId: s.providerId, root: s.root, status: s.cancelled ? "cancelled" : part < 1 ? "scanning" : "completed",
      files: Math.round(root.files * part), dirs: Math.round(root.dirs * part), bytes: Math.round(root.size * part), linksSkipped: 0, issueCount: 0, issues: [],
      current: part < 1 ? (s.nodes[Math.floor(part * s.nodes.length)]?.path ?? null) : null, elapsedMs: Math.min(elapsed, s.took), error: null,
    };
  };
  const startScan = (providerId: string, path: string) => {
    const s = space(providerId);
    const nodes: ScanNode[] = [];
    const add = (n: DemoNode, parent: ScanNode | null): ScanNode => {
      const x: ScanNode = { id: nodes.length, name: parent ? n.name : n.parent ? n.name : s.pathOf(n), path: s.pathOf(n), isDir: n.dir, size: n.size, files: n.dir ? 0 : 1, dirs: 0, modified: n.modified, parent, kids: [], node: n, gone: false };
      nodes.push(x);
      for (const c of n.children.values()) {
        const k = add(c, x);
        x.kids.push(k);
        x.size += k.size;
        x.files += k.files;
        x.dirs += k.dirs + (k.isDir ? 1 : 0);
      }
      return x;
    };
    add(s.getDir(path), null);
    const sc: Scan = { id: id(), providerId, root: path, nodes, started: Date.now(), took: 1200 * pace, cancelled: false, dup: noDup(), dupStart: 0 };
    scans.set(sc.id, sc);
    const tick = () => {
      if (!scans.has(sc.id)) return;
      const p = scanProgress(sc);
      emit("analyzer://progress", p);
      if (p.status === "scanning") setTimeout(tick, 150);
    };
    setTimeout(tick, 0);
    return sc.id;
  };
  const treeOf = (n: ScanNode, depth: number, max: number): TreeNode => {
    const out: TreeNode = { id: n.id, name: n.name, path: n.path, size: n.size, files: n.files, dirs: n.dirs, isDir: n.isDir, isLink: false, unreadable: false, ...(n.isDir ? {} : { category: categoryOf(n.name) }) };
    if (n.isDir && depth > 0) {
      const kids = n.kids.filter((k) => !k.gone).sort((a, b) => b.size - a.size);
      out.children = kids.slice(0, max).map((k) => treeOf(k, depth - 1, max));
      const rest = kids.slice(max);
      if (rest.length) out.rest = { count: rest.length, size: rest.reduce((a, k) => a + k.size, 0) };
    }
    return out;
  };
  const liveFiles = (s: Scan) => {
    const gone = (n: ScanNode | null): boolean => !!n && (n.gone || gone(n.parent));
    return s.nodes.filter((n) => !n.isDir && !gone(n));
  };
  const findDuplicates = (s: Scan, minSize: number) => {
    const groups = new Map<string, ScanNode[]>();
    for (const f of liveFiles(s)) if (f.size >= minSize) {
      const k = `${f.size}|${f.node.text ?? f.node.tag}`;
      groups.set(k, [...(groups.get(k) ?? []), f]);
    }
    const same = [...groups.values()].filter((g) => g.length > 1);
    const bySize = new Map<number, number>();
    for (const f of liveFiles(s)) if (f.size >= minSize) bySize.set(f.size, (bySize.get(f.size) ?? 0) + 1);
    const candidates = [...bySize].filter(([, n]) => n > 1);
    s.dup = {
      ...noDup(minSize),
      status: "completed",
      candidateFiles: candidates.reduce((a, [, n]) => a + n, 0),
      totalBytes: candidates.reduce((a, [size, n]) => a + size * n, 0),
      groups: same.map((g, i) => ({ size: g[0]!.size, hash: `sample-${i}`, paths: g.map((f) => f.path) })).sort((a, b) => b.size * (b.paths.length - 1) - a.size * (a.paths.length - 1)),
    };
    s.dup.hashedBytes = s.dup.totalBytes;
    s.dup.reclaimableBytes = s.dup.groups.reduce((a, g) => a + g.size * (g.paths.length - 1), 0);
  };
  const samePath = (a: string, b: string) => (a.includes("\\") ? a.toLowerCase() === b.toLowerCase() : a === b);

  // ---- Previews ----
  const noContents = (what: string) => fail("unsupported", `This sample file only has a name and a size, so ${what}.`, "Text files, pictures and the tones in Music have real contents.");
  const preview = (providerId: string, path: string, sheet?: string): FilePreviewData => {
    const n = space(providerId).get(path);
    if (!readable(providerId, n)) throw fail("password_required", "This file is protected. Enter the archive's password to see it.");
    const ext = extOf(n.name);
    if (n.art != null) return { kind: "image", mime: "image/jpeg", data: drawPicture(n.art).toDataURL("image/jpeg", 0.85).split(",")[1]! };
    if (n.tone) return { kind: "media", media: "audio", mime: "audio/wav", url: URL.createObjectURL(new Blob([toneWav(n.tone)], { type: "audio/wav" })) };
    if (n.sheets) {
      const names = Object.keys(n.sheets);
      const pick = sheet && n.sheets[sheet] ? sheet : names[0]!;
      return { kind: "table", sheets: names, sheet: pick, rows: n.sheets[pick]!, truncated: false };
    }
    if (n.text != null) return { kind: "text", text: n.text, truncated: false, format: n.doc ? "document" : ext === "json" ? "json" : ext === "md" ? "markdown" : ["txt", "log", "csv", "conf", ""].includes(ext) ? "plain" : "code" };
    return { kind: "unsupported", reason: "This sample file only has a name and a size, so there is nothing to preview." };
  };

  // ---- Archives ----
  const openArchive = (providerId: string, path: string) => {
    const s = space(providerId);
    if (!s.windows) throw fail("unsupported", "Archives can be opened from this PC's drives and SMB shares. Copy it here first to open it.");
    const n = s.get(path);
    if (!n.archive) throw noContents("it can't be opened");
    for (const a of archives.values()) if (a.source === n) return a.info;
    const pid = `archive:${id()}`;
    const root = n.archive.root;
    const t = totals(root);
    const info: ArchiveInfo = {
      providerId: pid, name: n.name, format: n.archive.format, containerProviderId: providerId, archivePath: path, files: t.files, totalSize: t.bytes, compressedSize: n.archive.format === "ZIP" ? n.size : null,
      unpacksToTemp: false, skippedCount: 0, encryptedFiles: [...walk(root)].filter((x) => x.locked).length, passwordSet: false, skipped: [], readOnlyReason: n.archive.format === "ZIP" ? null : `NEXUS can change ZIP archives, but not ${n.archive.format} archives.`,
    };
    archives.set(pid, { info, space: new Space(pid, new Map([["/", root]]), false, n.archive.format !== "ZIP"), password: n.archive.password, source: n });
    return info;
  };
  const archive = (pid: string) => archives.get(pid) ?? (() => { throw fail("not_connected", "This archive is closed.", "Open the archive file again from its folder."); })();

  // ---- Rules ----
  const planRule = (r: AutomationRule): AutomationPlan & { groups: Map<string, string[]> } => {
    const s = space(r.sourceProvider);
    const src = s.getDir(r.sourcePath);
    const ds = writable(r.destProvider);
    const dst = ds.getDir(r.destPath);
    if (isWithin(dst, src) || isWithin(src, dst)) throw fail("invalid_path", "The two folders can't be the same or inside each other.");
    const recent = (n: DemoNode) => Date.now() - n.modified < r.minAgeMinutes * 60_000;
    const plan = { files: [] as AutomationPlan["files"], tooRecent: 0, partial: 0, truncated: false, replaces: 0, conflicts: 0, groups: new Map<string, string[]>() };
    const add = (n: DemoNode, dest: string) => {
      const path = s.pathOf(n);
      plan.files.push({ path, name: n.name, size: n.dir ? totals(n).bytes : n.size });
      plan.groups.set(dest, [...(plan.groups.get(dest) ?? []), path]);
    };
    if (r.action !== "sync") {
      const match = matcher(r.pattern, r.matchCase);
      for (const n of src.children.values()) if (!n.dir && match(n.name)) recent(n) ? plan.tooRecent++ : add(n, r.destPath);
      return plan;
    }
    for (const row of compare(s, src, ds, dst, false).rows) {
      if (row.diff === "same" || row.diff === "right_only") continue;
      const parts = row.rel.split("/");
      const n = parts.reduce<DemoNode | undefined>((d, p) => d && s.child(d, p), src);
      if (!n) continue;
      if (row.diff === "left_only" || (row.diff === "left_newer" && r.conflict === "replace_older")) {
        if (recent(n)) plan.tooRecent++;
        else {
          if (row.diff === "left_newer") plan.replaces++;
          add(n, parts.slice(0, -1).reduce((d, p) => ds.join(d, p), r.destPath));
        }
      } else plan.conflicts++;
    }
    return plan;
  };
  const runRule = (rid: number): AutomationRun => {
    const r = rules.find((x) => x.id === rid);
    if (!r) throw fail("not_found", "That rule no longer exists.");
    const plan = planRule(r);
    const jobs = [...plan.groups].map(([dest, paths]) => transfers.start(r.action === "move" ? "move" : "copy", r.sourceProvider, paths, r.destProvider, dest, r.action === "sync" ? "replace" : (r.conflict as "skip" | "keep_both")));
    const n = plan.files.length;
    const verb = r.action === "move" ? "move" : "copy";
    const message = n ? `Queued ${n} item${n === 1 ? "" : "s"} to ${verb} (results in Transfers).` : r.action === "sync" ? "Already in sync." : `No files to ${verb}.`;
    r.lastRun = Date.now();
    r.lastResult = message;
    emit("automation://ran", rid);
    return { jobId: jobs[0] ?? null, files: n, message };
  };

  const VOLUMES: [string, string, string, Volume["driveType"], number, number, string[]][] = [
    ["C:\\", "System", "NTFS", "fixed", 512 * GB, 190 * GB, []],
    ["D:\\", "Work", "NTFS", "fixed", 2048 * GB, 620 * GB, []],
    ["E:\\", "USB stick", "exFAT", "removable", 64 * GB, 9 * GB, ["No file permissions or symbolic links.", "Not journaled: unplugging during writes can corrupt data."]],
  ];
  const free = (n: DemoNode, total: number, other: number) => Math.max(0, total - other - totals(n).bytes);
  const unixOf = (n: DemoNode): UnixPermissions => ({ mode: n.mode, uid: 1000, gid: 1000, user: "deploy", group: "deploy" });

  const commands: Record<string, (a: Args) => unknown> = {
    // Files
    list_providers: () => [],
    list_volumes: (): Volume[] => VOLUMES.map(([root, label, filesystem, driveType, total, other, limitations]) => ({ root, label, filesystem, driveType, status: "ready", totalBytes: total, freeBytes: free(local.roots.get(root)!, total, other), readOnly: false, remotePath: null, limitations })),
    known_folders: () => known.map(([kid, label, path]) => ({ id: kid, label, path })),
    list_directory: ({ providerId, path }) => {
      const s = space(providerId);
      const d = s.getDir(path);
      return { providerId, path: s.pathOf(d), parent: d.parent ? s.pathOf(d.parent) : null, entries: [...d.children.values()].map((n) => s.entry(n)), skipped: 0 };
    },
    stat_entry: ({ providerId, path }) => space(providerId).entry(space(providerId).get(path)),
    get_capabilities: ({ providerId, path }) => {
      const s = space(providerId);
      const kind = providerId.split(":")[0] as "local" | "smb" | "sftp" | "webdav" | "ftp" | "s3" | "archive";
      const usb = kind === "local" && path.toUpperCase().startsWith("E:");
      return capabilities(kind, kind === "local" && !usb, usb, s.readOnly);
    },
    create_folder: ({ providerId, parent, name }) => {
      const s = writable(providerId);
      const d = s.getDir(parent);
      if (s.child(d, name.trim())) throw fail("already_exists", `An item named "${name.trim()}" already exists here.`);
      const n = makeNode(name.trim(), true);
      s.attach(d, n);
      changed(d);
      const remove: Step = () => {
        if (n.children.size) throw fail("unsupported", `"${n.name}" is no longer empty, so it was not removed.`);
        s.detach(n);
        changed(d);
        return { jobId: null, folders: here(providerId, s, d), opposite: create };
      };
      const create: Step = () => {
        if (s.child(d, n.name)) throw fail("already_exists", `An item named "${n.name}" already exists here.`);
        s.attach(d, n);
        changed(d);
        return { jobId: null, folders: here(providerId, s, d), opposite: remove };
      };
      undoable(`new folder "${n.name}"`, null, remove);
      return s.entry(n);
    },
    rename_entry: ({ providerId, path, newName }) => {
      const s = writable(providerId);
      const n = s.get(path);
      const d = n.parent;
      if (!d) throw fail("invalid_path", "A drive or share root can't be renamed here.");
      const clash = s.child(d, newName);
      if (clash && clash !== n) throw fail("already_exists", `An item named "${newName}" already exists in this folder.`);
      const old = n.name;
      const name = (to: string) => {
        s.detach(n);
        n.name = to;
        s.attach(d, n);
        changed(d);
      };
      name(newName);
      const back = (to: string, other: string): Step => () => {
        const taken = s.child(d, to);
        if (taken && taken !== n) throw fail("already_exists", `An item named "${to}" already exists in this folder.`);
        name(to);
        return { jobId: null, folders: here(providerId, s, d), opposite: back(other, to) };
      };
      undoable(`rename of "${old}"`, null, back(old, newName));
      return s.entry(n);
    },
    rename_many: ({ providerId, items }) => {
      const s = writable(providerId);
      const list = (items as { path: string; name: string }[]).map((i) => ({ n: s.get(i.path), to: i.name.trim() })).filter((i) => i.n.name !== i.to);
      const d = list[0]?.n.parent;
      if (!d) return { renamed: [], failed: [] };
      const apply = (names: { n: DemoNode; to: string }[]): Step => () => {
        const moving = new Set(names.map((i) => i.n));
        const taken = names.find((i, at) => {
          const clash = s.child(d, i.to);
          return (clash && !moving.has(clash)) || names.findIndex((j) => j.to.toLowerCase() === i.to.toLowerCase()) !== at;
        });
        if (taken) throw fail("already_exists", `An item named "${taken.to}" already exists in this folder. Nothing was renamed.`);
        const back = names.map((i) => ({ n: i.n, to: i.n.name }));
        names.forEach((i) => s.detach(i.n));
        for (const i of names) {
          i.n.name = i.to;
          s.attach(d, i.n);
        }
        changed(d);
        return { jobId: null, folders: here(providerId, s, d), opposite: apply(back) };
      };
      const from = list.map((i) => ({ path: s.pathOf(i.n), name: i.n.name }));
      const { opposite } = apply(list)();
      undoable(`rename of ${what(from.map((f) => f.name))}`, null, opposite!);
      return { renamed: list.map((i, at) => ({ from: from[at]!.path, to: s.pathOf(i.n) })), failed: [] };
    },
    delete_entries: ({ providerId, paths, permanent }) => {
      const s = writable(providerId);
      const recycles = (p: string) => providerId === "local" && !p.toUpperCase().startsWith("E:");
      if (!permanent && !paths.every(recycles)) throw fail("unsupported", "This location has no Recycle Bin.");
      const gone: { n: DemoNode; d: DemoNode }[] = [];
      const report = { deleted: [] as string[], failed: [] as { path: string; message: string }[], recycled: !permanent };
      for (const p of paths as string[]) {
        const n = s.find(p);
        if (!n?.parent) {
          report.failed.push({ path: p, message: n ? `"${p}" is a drive or server root and can't be deleted.` : "It no longer exists." });
          continue;
        }
        const d = n.parent;
        s.detach(n);
        changed(d);
        gone.push({ n, d });
        report.deleted.push(p);
      }
      const folders = () => gone.map((g) => ({ providerId, path: s.pathOf(g.d) }));
      const restore: Step = () => {
        if (gone.some((g) => s.child(g.d, g.n.name))) throw fail("already_exists", "An item with that name exists again.");
        for (const g of gone) {
          s.attach(g.d, g.n);
          changed(g.d);
        }
        return { jobId: null, folders: folders(), opposite: recycle };
      };
      const recycle: Step = () => {
        for (const g of gone) {
          if (g.n.parent) s.detach(g.n);
          changed(g.d);
        }
        return { jobId: null, folders: folders(), opposite: restore };
      };
      if (!permanent && gone.length) undoable(`delete of ${what(gone.map((g) => g.n.name))}`, null, restore);
      return report;
    },
    provider_space: ({ providerId }) => {
      const s = space(providerId);
      if (!providerId.startsWith("sftp:")) return null;
      const total = 200 * GB;
      return { totalBytes: total, freeBytes: free(s.roots.get("/")!, total, 60 * GB) };
    },
    unix_permissions: ({ providerId, path }) => (providerId.startsWith("sftp:") ? unixOf(space(providerId).get(path)) : null),
    set_unix_mode: ({ providerId, path, mode }) => {
      const n = space(providerId).get(path);
      n.mode = mode & 0o7777;
      return unixOf(n);
    },
    win_permissions: ({ providerId, path }) => {
      space(providerId).get(path);
      const entry = (account: string, rights: string) => ({ account, allow: true, rights, inherited: true });
      return { owner: "DEMO-PC\\Demo", unrestricted: false, entries: [entry("NT AUTHORITY\\SYSTEM", "Full control"), entry("BUILTIN\\Administrators", "Full control"), entry("DEMO-PC\\Demo", "Full control")] };
    },
    set_win_attributes: ({ providerId, path, readonly, hidden }) => {
      const n = writable(providerId).get(path);
      n.readonly = readonly ?? n.readonly;
      n.hidden = hidden ?? n.hidden;
      changed(n.parent);
      return { readonly: n.readonly, hidden: n.hidden };
    },
    watch_start: ({ providerId, path }) => {
      const s = space(providerId);
      const wid = id();
      watches.set(wid, { space: s, path });
      return { id: wid, mode: providerId.startsWith("archive:") ? "none" : providerId.startsWith("sftp:") ? "poll" : "notify" };
    },
    watch_stop: ({ id: wid }) => void watches.delete(wid),

    // Previews and checksums
    preview_file: ({ providerId, path, sheet }) => preview(providerId, path, sheet),
    system_icon: () => new ArrayBuffer(0),
    read_image: async ({ providerId, path }) => {
      const n = space(providerId).get(path);
      if (n.art == null) throw noContents("there is no picture to show");
      if (!readable(providerId, n)) throw fail("password_required", "This file is protected.");
      const blob = await new Promise<Blob | null>((r) => drawPicture(n.art!, 480, 320).toBlob(r, "image/png"));
      return blob!.arrayBuffer();
    },
    checksum_file: async ({ providerId, path, algos }) => {
      const n = space(providerId).get(path);
      if (!readable(providerId, n)) throw fail("password_required", "This file is protected. Enter the archive's password first.");
      if (n.text == null || n.doc) throw noContents("it has no checksum");
      const data = new TextEncoder().encode(n.text);
      return { size: n.size, sums: await Promise.all((algos as ChecksumAlgo[]).map(async (algo) => ({ algo, hex: await digest(algo, data) }))) };
    },
    checksum_cancel: () => undefined,

    // Archives
    archive_open: ({ providerId, path }) => ({ ...openArchive(providerId, path) }),
    archives_list: () => [...archives.values()].map((a) => {
      const t = totals(a.source.archive!.root);
      return { ...a.info, files: t.files, totalSize: t.bytes };
    }),
    archive_unlock: ({ providerId, password }) => {
      const a = archive(providerId);
      if (password !== a.password) throw fail("password_required", `That password is not correct. (In this demo it is "${DEMO_ZIP_PASSWORD}".)`);
      a.info.passwordSet = true;
      return { ...a.info };
    },
    archive_lock: ({ providerId }) => {
      const a = archive(providerId);
      a.info.passwordSet = false;
      return { ...a.info };
    },

    // Transfers
    transfer_start: (a) => {
      space(a.providerId);
      writable(a.destinationProviderId);
      return transfers.start(a.kind, a.providerId, a.sources, a.destinationProviderId, a.destination, a.policy, true);
    },
    transfer_list: () => transfers.list(),
    transfer_cancel: (a) => transfers.cancel(a.id),
    transfer_pause: (a) => transfers.pause(a.id, a.paused),
    transfer_resolve_conflict: (a) => transfers.resolve(a.id, a.action, a.applyToRemaining),
    transfer_retry: (a) => transfers.retry(a.id),
    transfer_reorder: (a) => transfers.reorder(a.id, a.by),
    transfer_speed_limit: () => transfers.limit,
    transfer_set_speed_limit: (a) => {
      transfers.limit = a.bytesPerSec;
    },
    transfer_clear_finished: () => transfers.clearFinished(),
    // The page can't reach the Windows clipboard; copy and paste work inside the demo.
    clipboard_read_files: () => ({ sequence: 0, files: null }),
    clipboard_write_files: () => {
      throw desktopOnly("Sharing copied files with other programs isn't possible from a web page.");
    },
    clipboard_clear: () => {},
    drag_out: () => {
      throw desktopOnly("Files can't be dragged out of a web page.");
    },
    dropped_files: () => {
      throw desktopOnly("The demo can't take files from your PC.");
    },
    undo_state: undoState,
    undo_last: (a) => step("undo", a.id),
    redo_last: (a) => step("redo", a.id),
    transfer_verify_mode: () => transfers.verify,
    transfer_set_verify_mode: (a) => {
      transfers.verify = a.mode;
    },
    transfer_history: (a) => transfers.history.slice(0, a.limit ?? 500),
    transfer_history_clear: (a) => {
      const before = transfers.history.length;
      transfers.history = a.id == null ? [] : transfers.history.filter((h) => h.id !== a.id);
      return before - transfers.history.length;
    },

    // Search and compare
    search_start: (a) => search(a.providerId, a.path, a.options),
    search_update: ({ id: sid, from }) => {
      const u = found.get(sid);
      if (!u) throw fail("not_found", "This search no longer exists.");
      return { ...u, hits: u.hits.slice(from) };
    },
    search_cancel: () => undefined,
    search_close: ({ id: sid }) => void found.delete(sid),
    search_forget: () => undefined,
    saved_searches_list: () => [...searches],
    saved_search_add: ({ search: s }) => {
      const n = { ...s, id: id() };
      searches = [...searches, n];
      return n;
    },
    saved_search_delete: ({ id: sid }) => void (searches = searches.filter((s) => s.id !== sid)),
    compare_start: ({ leftProvider, leftPath, rightProvider, rightPath, options }) => {
      const [ls, rs] = [space(leftProvider), space(rightProvider)];
      const [l, r] = [ls.getDir(leftPath), rs.getDir(rightPath)];
      if (isWithin(l, r) || isWithin(r, l)) throw fail("invalid_path", "Pick two different folders, neither inside the other.");
      const cid = id();
      compares.set(cid, compare(ls, l, rs, r, options.content));
      return cid;
    },
    compare_update: ({ id: cid, from }) => {
      const c = compares.get(cid);
      if (!c) throw fail("not_found", "This comparison no longer exists.");
      return { id: cid, status: "done", folders: c.folders, files: c.files, bytesCompared: 0, unreadable: [], current: null, elapsedMs: 0, error: null, total: c.rows.length, rows: c.rows.slice(from) };
    },
    compare_cancel: () => undefined,
    compare_close: ({ id: cid }) => void compares.delete(cid),

    // Storage analysis
    analyzer_start: (a) => startScan(a.providerId, a.path),
    analyzer_progress: (a) => scanProgress(scan(a.id)),
    analyzer_cancel: (a) => void (scan(a.id).cancelled = true),
    analyzer_close: (a) => void scans.delete(a.id),
    analyzer_tree: (a) => {
      const n = scan(a.id).nodes[a.node];
      if (!n) throw fail("not_found", "That folder is not part of this analysis.");
      return treeOf(n, a.depth, a.maxChildren);
    },
    analyzer_largest: (a): AnalyzedFile[] =>
      liveFiles(scan(a.id))
        .map((f) => ({ id: f.id, path: f.path, name: f.name, size: f.size, modified: f.modified, category: categoryOf(f.name), remoteOnly: false }))
        .filter((f) => !a.category || f.category === a.category)
        .sort((x, y) => y.size - x.size)
        .slice(0, a.limit),
    analyzer_categories: (a): CategoryTotal[] => {
      const m = new Map<FileCategory, CategoryTotal>();
      for (const f of liveFiles(scan(a.id))) {
        const category = categoryOf(f.name);
        const t = m.get(category) ?? { category, files: 0, bytes: 0 };
        t.files++;
        t.bytes += f.size;
        m.set(category, t);
      }
      return [...m.values()].sort((x, y) => y.bytes - x.bytes);
    },
    analyzer_duplicates_start: (a) => findDuplicates(scan(a.id), a.minSize),
    analyzer_duplicates_cancel: () => undefined,
    analyzer_duplicates: (a) => ({ ...scan(a.id).dup }),
    analyzer_forget: (a) => {
      const s = scan(a.id);
      let n = 0;
      for (const p of a.paths as string[]) {
        const x = s.nodes.find((k) => !k.gone && samePath(k.path, p));
        if (!x) continue;
        x.gone = true;
        n++;
        for (let up = x.parent; up; up = up.parent) {
          up.size -= x.size;
          up.files -= x.files;
          up.dirs -= x.dirs + (x.isDir ? 1 : 0);
        }
      }
      if (s.dup.status === "completed") findDuplicates(s, s.dup.minSize);
      return n;
    },
    analyzer_renamed: (a) => {
      const s = scan(a.id);
      const x = s.nodes.find((k) => !k.gone && samePath(k.path, a.path));
      if (!x) return;
      x.name = a.newName;
      const redo = (n: ScanNode) => {
        n.path = space(s.providerId).join(n.parent!.path, n.name);
        n.kids.forEach(redo);
      };
      if (x.parent) redo(x);
      if (s.dup.status === "completed") findDuplicates(s, s.dup.minSize);
    },

    // Bookmarks and layouts
    bookmarks_list: () => bookmarks.map((b) => ({ ...b })),
    bookmark_add: ({ providerId, path, label }) => {
      if (bookmarks.some((b) => b.providerId === providerId && samePath(b.path, path))) throw fail("already_exists", "This folder is already bookmarked.");
      const b: Bookmark = { id: id(), providerId, path, label: label.trim(), position: bookmarks.length, defaultId: null };
      bookmarks.push(b);
      return { ...b };
    },
    bookmark_remove: ({ id: bid }) => {
      bookmarks = bookmarks.filter((b) => b.id !== bid);
      renumber();
    },
    bookmark_rename: ({ id: bid, label }) => void (mark(bid).label = label.trim()),
    bookmark_move: ({ id: bid, index }) => {
      const b = mark(bid);
      bookmarks = bookmarks.filter((x) => x !== b);
      bookmarks.splice(Math.max(0, index), 0, b);
      renumber();
    },
    bookmarks_restore_defaults: () => {
      const missing = known.filter(([d]) => !bookmarks.some((b) => b.defaultId === d));
      bookmarks.push(...missing.map(defaultMark));
      renumber();
      return missing.length;
    },
    layouts_list: () => [...layouts].map(([name, l]) => ({ name, updatedAt: l.updatedAt })),
    layout_get: ({ name }) => layouts.get(name)?.data ?? (() => { throw fail("not_found", "That layout no longer exists."); })(),
    layout_save: ({ name, data }) => {
      layouts.set(name, { data, updatedAt: Date.now() });
      return { name, updatedAt: Date.now() };
    },
    layout_delete: ({ name }) => void layouts.delete(name),

    // Rules
    automation_list: () => rules.map((r) => ({ ...r })),
    automation_save: ({ rule }) => {
      const r: AutomationRule = { ...rule, id: rule.id || id() };
      planRule(r); // refuses folders that don't exist or overlap
      rules = rules.some((x) => x.id === r.id) ? rules.map((x) => (x.id === r.id ? r : x)) : [...rules, r];
      return { ...r };
    },
    automation_delete: ({ id: rid }) => void (rules = rules.filter((r) => r.id !== rid)),
    automation_preview: ({ rule }) => {
      const { groups: _, ...plan } = planRule(rule);
      return plan;
    },
    automation_run: ({ id: rid }) => runRule(rid),

    // Connections. A typed password is never used, kept or sent anywhere.
    connections_list: () => connections.map(state),
    connection_save: ({ profile }) => {
      const p: ConnectionProfile = { ...profile, id: profile.id || id(), rememberSecret: false };
      const i = connections.findIndex((c) => c.id === p.id);
      if (i >= 0) connections[i] = p;
      else connections.push(p);
      emit("connections://changed", null);
      return p;
    },
    connection_delete: ({ id: cid }) => {
      const i = connections.findIndex((c) => c.id === cid);
      if (i >= 0) connections.splice(i, 1);
      connected.delete(cid);
      bookmarks = bookmarks.filter((b) => !b.providerId.endsWith(`:${cid}`) || b.providerId === "local");
      renumber();
    },
    connection_test: ({ profile }): TestReport => {
      if (!sampleServer(profile)) {
        const error = unreachable(profile);
        return { ok: false, steps: [{ name: "Connect", ok: false, detail: error.message, millis: 0 }], outcome: null, error };
      }
      const steps = ["Connect", "Sign in", "Open the start folder"].map((name) => ({ name, ok: true, detail: "Sample server, simulated in this page.", millis: 0 }));
      return { ok: true, steps, outcome: connectedOutcome(profile), error: null };
    },
    connection_connect: ({ id: cid }) => connect(cid),
    // The demo has no cloud accounts and never asks anyone to sign in.
    cloud_services: () => [],
    connection_sign_in: () => fail("unsupported", "The demo can't sign in to cloud accounts."),
    connection_sign_in_cancel: () => undefined,
    connection_disconnect: ({ id: cid }) => {
      connected.delete(cid);
      setStatus(cid, "disconnected");
    },
    connection_prompt_answer: ({ requestId, answers }) => {
      const q = questions.get(requestId);
      if (!q) throw fail("not_found", "The server stopped waiting for this answer. Connect again.");
      questions.delete(requestId);
      q(answers);
    },
    host_key_trust: ({ host, port }) => void connections.filter((c) => c.host === host && c.port === port).forEach((c) => trusted.add(c.id)),
    host_key_forget: ({ host, port }) => connections.filter((c) => c.host === host && c.port === port && trusted.delete(c.id)).length,

    // App
    app_info: () => ({ version: "browser demo", dataDir: null, database: null }),
    update_check: () => { throw desktopOnly("The demo is always the latest version."); },
    update_open_page: () => void window.open("https://github.com/TateTheBait/NEXUS/releases", "_blank", "noopener"),
    storage_status: () => ({ persistent: false }),
    editors_list: () => ({ editors: [], defaultEditor: null }),
    editor_set_default: () => undefined,
    editor_remove: () => ({ editors: [], defaultEditor: null }),
    editor_add: () => { throw desktopOnly("Editors can't be added here."); },
    edit_sessions: () => [],
    edit_upload_now: () => { throw desktopOnly("Editing files in other apps isn't possible here."); },
    edit_resolve: () => { throw desktopOnly("Editing files in other apps isn't possible here."); },
    edit_close: () => { throw desktopOnly("Editing files in other apps isn't possible here."); },
    file_open: () => { throw desktopOnly("Files can't be opened in other apps from a web page. Select one to preview it in Properties."); },
    open_with_system: () => { throw desktopOnly("Files can't be opened in other apps from a web page."); },
    open_vscode_website: () => void window.open("https://code.visualstudio.com/", "_blank", "noopener"),
    reveal_in_explorer: () => { throw desktopOnly("Windows Explorer can't be opened from a web page."); },
    open_tab_window: () => { throw desktopOnly("Tabs can't move to their own window here."); },
    send_to_main: () => { throw desktopOnly("There is only one window here."); },
    request_dock: () => { throw desktopOnly("There is only one window here."); },
    "plugin:window|is_maximized": () => false,
  };

  // Scheduled rules, checked twice a minute as in the desktop app.
  if (pace) {
    setInterval(() => {
      for (const r of rules) {
        if (!r.enabled || !r.intervalMinutes || Date.now() - (r.lastRun ?? 0) < r.intervalMinutes * 60_000) continue;
        try {
          runRule(r.id);
        } catch (e) {
          r.lastRun = Date.now();
          r.lastResult = `Didn't run: ${(e as NexusError).message}`;
          emit("automation://ran", r.id);
        }
      }
    }, 30_000);
  }

  return {
    commands: Object.keys(commands),
    busy: () => transfers.list().some((j) => !isFinished(j.status)),
    async invoke(cmd: string, args: unknown): Promise<unknown> {
      const f = commands[cmd];
      if (f) return f((args ?? {}) as Args);
      if (cmd.startsWith("plugin:")) return null; // window buttons and the like
      throw desktopOnly("This isn't part of the browser demo.");
    },
  };
}
