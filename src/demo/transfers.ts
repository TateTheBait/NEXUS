// Browser demo only: the transfer queue, run against the in-memory files.
// The steps (plan, conflicts, verify) follow the desktop app; speed is simulated.
import { isFinished, type Conflict, type ConflictAction, type ConflictPolicy, type HistoryEntry, type TransferJob, type TransferKind, type VerifyMode } from "../types/nexus";
import { baseName, parentOf } from "../lib/paths";
import { fail, isWithin, makeNode, totals, walk, type DemoNode, type Space } from "./vfs";

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
const FORMATS: [string, string][] = [[".tar.gz", "TAR.GZ"], [".tar.bz2", "TAR.BZ2"], [".tar.xz", "TAR.XZ"], [".tar.zst", "TAR.ZST"], [".tar", "TAR"], [".7z", "7z"], [".zip", "ZIP"]];

/** What a transfer did, so it can be undone. */
export interface Record {
  job: TransferJob;
  pairs: { was: string; now: string }[];
  created: string[];
  removed: string[];
  replaced: number;
  copies: { src: string; dst: string; modified: number | null; size: number }[];
}
/** An undo (`back`) or redo that runs as a transfer. */
export interface Again {
  what: "move_back" | "remove_copies" | "copy_again";
  rec: Record;
  back: boolean;
  label: string;
  epoch: number;
}
const newRecord = (job: TransferJob): Record => ({ job, pairs: [], created: [], removed: [], replaced: 0, copies: [] });

interface Running {
  job: TransferJob;
  cancelled: boolean;
  decide: ((a: ConflictAction) => void) | null;
  /** Bytes moved since the last pause, for pacing. */
  owed: number;
  rate: number;
  /** Kept for what the user started. */
  record?: Record;
  again?: Again;
  begin?: () => Promise<void>;
  failed: Failed;
  /** Only these, from an earlier transfer. */
  only?: Failed;
}
/** What a transfer couldn't do, and a move's folders that weren't empty yet. */
interface Failed {
  items: { src: string; dst: string }[];
  dirs: string[];
}
const nothing = (): Failed => ({ items: [], dirs: [] });
class Cancelled extends Error {}

export class DemoTransfers {
  private jobs = new Map<number, Running>();
  private next = 0;
  history: HistoryEntry[] = [];
  verify: VerifyMode = "moves";
  /** Bytes per second for all together, 0 for no limit. */
  limit = 0;
  private waiting: Running[] = [];
  private free = 2;

  constructor(
    private space: (providerId: string) => Space,
    private emit: (event: string, payload: unknown) => void,
    private changed: (dir: DemoNode | null) => void,
    /** False while an archive's password is missing. */
    private readable: (providerId: string, n: DemoNode) => boolean,
    /** 0 in tests: no waiting. */
    private pace = 1,
    private onRecord: (r: Record, kind: TransferKind, again?: Again) => void = () => {},
  ) {}

  list = () => [...this.jobs.values()].map((r) => structuredClone(r.job));

  private enqueue(r: Running, src: Space, dst: Space) {
    this.jobs.set(r.job.id, r);
    r.begin = () => this.run(r, src, dst);
    this.waiting.push(r);
    this.update(r);
    this.startWaiting();
  }

  /** In order; paused ones keep their place but don't hold up the others. */
  private startWaiting() {
    while (this.free > 0) {
      const at = this.waiting.findIndex((r) => r.job.status !== "paused");
      if (at < 0) break;
      const [r] = this.waiting.splice(at, 1);
      this.free--;
      r!.job.queuePlace = null;
      void r!.begin!().finally(() => {
        this.free++;
        this.startWaiting();
      });
    }
    this.numberQueue();
  }

  private numberQueue() {
    this.waiting.forEach((r, i) => {
      if (r.job.queuePlace === i + 1) return;
      r.job.queuePlace = i + 1;
      this.update(r);
    });
  }

  reorder(id: number, by: number) {
    const r = this.get(id);
    const at = this.waiting.indexOf(r);
    if (at < 0) throw fail("unsupported", "This transfer is not waiting in the queue any more.");
    this.waiting.splice(at, 1);
    this.waiting.splice(Math.max(0, Math.min(this.waiting.length, at + by)), 0, r);
    this.numberQueue();
  }

  start(kind: TransferKind, providerId: string, sources: string[], destProvider: string, destination: string, policy: ConflictPolicy, byUser = false): number {
    if (kind === "remove") throw fail("unsupported", "Copies are only removed by undoing them.");
    if (sources.length === 0) throw fail("invalid_path", "Nothing was selected to transfer.");
    const src = this.space(providerId);
    const dst = this.space(destProvider);
    if (dst.readOnly) throw fail("unsupported", "Only ZIP archives can be changed. Choose a normal folder as the destination.");
    const inArchive = (id: string) => id.startsWith("archive:");
    if (kind === "move" && providerId !== destProvider && (inArchive(providerId) || inArchive(destProvider))) throw fail("unsupported", "Files can be copied into and out of an archive, not moved.");
    if (kind === "copy" && inArchive(destProvider) && [...walk(dst.getDir("/"))].some((n) => n.locked)) throw fail("unsupported", "Files in this archive are password-protected, but NEXUS can't encrypt files it adds: anyone could read them without the password.");
    if (kind === "compress") {
      if (!dst.windows) throw fail("unsupported", "Archives can be made on this PC or an SMB share.");
      if (!FORMATS.some(([e]) => destination.toLowerCase().endsWith(e))) throw fail("invalid_path", "End the name with .zip, .7z, .tar, .tar.gz, .tar.bz2, .tar.xz or .tar.zst.");
    } else {
      const d = dst.getDir(destination);
      for (const p of sources) {
        const n = src.get(p);
        if (!n.parent) throw fail("invalid_path", `"${p}" is a drive or server root and can't be transferred as an item.`);
        if (n.dir && isWithin(d, n)) throw fail("invalid_path", `"${p}" can't be put into itself.`);
      }
    }
    const job: TransferJob = {
      id: ++this.next, kind, undo: false, providerId, destinationProviderId: destProvider, sources, destination, policy, status: "queued",
      totalBytes: 0, doneBytes: 0, totalFiles: 0, doneFiles: 0, verifiedFiles: 0, readBackFiles: 0, checking: false, skippedFiles: 0, resumedFiles: 0,
      current: null, bytesPerSec: 0, errors: [], warnings: [], conflict: null, message: null, queuePlace: null, retryItems: 0, createdAt: Date.now(), finishedAt: null,
    };
    const r: Running = { job, cancelled: false, decide: null, owed: 0, rate: 1, failed: nothing() };
    if (byUser && kind !== "compress") r.record = newRecord(job);
    this.enqueue(r, src, dst);
    return job.id;
  }

  replay(again: Again): number {
    const { rec, what } = again;
    const from = rec.job;
    const ends = {
      move_back: { kind: "move", providerId: from.destinationProviderId, destinationProviderId: from.providerId, sources: rec.pairs.map((p) => p.now), destination: parentOf(from.sources[0]!) ?? from.sources[0]! },
      remove_copies: { kind: "remove", providerId: from.destinationProviderId, destinationProviderId: from.destinationProviderId, sources: [...rec.created, ...rec.copies.map((c) => c.dst)].filter((p) => parentOf(p) === from.destination), destination: from.destination },
      copy_again: { kind: "copy", providerId: from.providerId, destinationProviderId: from.destinationProviderId, sources: from.sources, destination: from.destination },
    } as const;
    const e = ends[what];
    const src = this.space(e.providerId);
    const dst = this.space(e.destinationProviderId);
    const job: TransferJob = {
      ...structuredClone(from), ...e, sources: [...e.sources], id: ++this.next, undo: again.back, policy: "ask", status: "queued",
      totalBytes: 0, doneBytes: 0, totalFiles: 0, doneFiles: 0, verifiedFiles: 0, readBackFiles: 0, skippedFiles: 0, errors: [], warnings: [], message: null, queuePlace: null, retryItems: 0, createdAt: Date.now(), finishedAt: null,
    };
    // Doing a copy again needs the first job's folders, not those of the job that removed it.
    const r: Running = { job, cancelled: false, decide: null, owed: 0, rate: 1, failed: nothing(), again, record: newRecord(what === "remove_copies" ? from : job) };
    this.enqueue(r, src, dst);
    return job.id;
  }

  private ensureDir(r: Running, space: Space, path: string): DemoNode {
    if (space.find(path)) return space.getDir(path);
    const dir = this.ensureDir(r, space, parentOf(path)!);
    const n = makeNode(baseName(path), true);
    space.attach(dir, n);
    r.record?.created.push(path);
    this.changed(dir);
    return n;
  }

  private dropEmpty(r: Running, space: Space, dirs: string[]) {
    for (const d of [...dirs].reverse()) {
      const n = space.find(d);
      const parent = n?.parent ?? null;
      if (!n || n.children.size) continue;
      space.detach(n);
      r.record?.removed.push(d);
      this.changed(parent);
    }
  }

  private async removeCopies(r: Running, rec: Record, src: Space) {
    const originals = this.space(rec.job.providerId);
    r.job.totalFiles = rec.copies.length;
    r.job.totalBytes = rec.copies.reduce((a, c) => a + c.size, 0);
    for (const c of rec.copies) {
      if (r.cancelled) throw new Cancelled();
      r.job.current = c.dst;
      r.job.doneBytes += c.size;
      const now = src.find(c.dst);
      const from = originals.find(c.src);
      const same = (n: DemoNode | null | undefined) => !!n && !n.dir && n.size === c.size && n.modified === c.modified;
      if (now && !same(now)) r.job.warnings.push({ path: c.dst, message: "Kept: it was changed after it was copied." });
      else if (now && !same(from)) r.job.warnings.push({ path: c.dst, message: "Kept: its original was changed or is gone, so this may be the only copy." });
      else if (now) {
        const dir = now.parent;
        src.detach(now);
        this.changed(dir);
        r.job.doneFiles++;
        r.record?.copies.push(c);
        continue;
      }
      r.job.skippedFiles++;
    }
    this.dropEmpty(r, src, rec.created);
  }

  private async copyAgain(r: Running, rec: Record, src: Space, dst: Space) {
    for (const d of [...rec.removed].reverse()) this.ensureDir(r, dst, d);
    for (const c of rec.copies) {
      const n = src.find(c.src);
      if (n) await this.item(r, src, n, dst, this.ensureDir(r, dst, parentOf(c.dst)!), baseName(c.dst));
      else r.job.errors.push({ path: c.src, message: "The original no longer exists." });
    }
  }

  private async putBack(r: Running, rec: Record, src: Space, dst: Space) {
    for (const d of [...rec.removed].reverse()) this.ensureDir(r, dst, d);
    for (const { was, now } of [...rec.pairs].reverse()) {
      const n = src.find(now);
      if (n) await this.item(r, src, n, dst, this.ensureDir(r, dst, parentOf(was)!), baseName(was));
    }
    this.dropEmpty(r, src, rec.created);
  }

  private update(r: Running) {
    this.emit("transfer://update", structuredClone(r.job));
  }
  private get(id: number) {
    const r = this.jobs.get(id);
    if (!r) throw fail("not_found", `Transfer #${id} no longer exists.`);
    return r;
  }

  cancel(id: number) {
    const r = this.get(id);
    r.cancelled = true;
    r.decide?.("cancel");
    const at = this.waiting.indexOf(r);
    if (at < 0) return;
    this.waiting.splice(at, 1);
    r.job.status = "cancelled";
    this.finish(r);
    this.numberQueue();
  }
  pause(id: number, paused: boolean) {
    const r = this.get(id);
    if (isFinished(r.job.status)) throw fail("unsupported", "This transfer has already finished.");
    if (r.job.status === "awaiting_conflict") return;
    r.job.status = paused ? "paused" : this.waiting.includes(r) ? "queued" : "running";
    r.job.bytesPerSec = 0;
    this.update(r);
    if (!paused) this.startWaiting();
  }
  resolve(id: number, action: ConflictAction, rest: boolean) {
    const r = this.get(id);
    if (!r.decide) throw fail("unsupported", "This transfer is not waiting for a decision.");
    if (rest && action !== "cancel") r.job.policy = action;
    r.decide(action);
  }
  retry(id: number) {
    const { job, again, record, failed, only } = this.get(id);
    if (!isFinished(job.status) || job.status === "completed") throw fail("unsupported", "Only failed, cancelled or partially completed transfers can be retried.");
    // Only what failed: files that arrived are left alone and not asked about.
    const what = job.retryItems > 0 ? failed : only;
    if (what) {
      const next: TransferJob = {
        ...structuredClone(job), sources: what.items.map((i) => i.src), id: ++this.next, status: "queued",
        totalBytes: 0, doneBytes: 0, totalFiles: 0, doneFiles: 0, verifiedFiles: 0, readBackFiles: 0, skippedFiles: 0, errors: [], warnings: [], message: null, retryItems: 0, createdAt: Date.now(), finishedAt: null,
      };
      this.enqueue({ job: next, cancelled: false, decide: null, owed: 0, rate: 1, failed: nothing(), only: what, record: record && newRecord(next) }, this.space(job.providerId), this.space(job.destinationProviderId));
      return next.id;
    }
    if (again) return this.replay(again);
    return this.start(job.kind, job.providerId, job.sources, job.destinationProviderId, job.destination, "ask", !!record);
  }
  clearFinished() {
    for (const [id, r] of this.jobs) if (isFinished(r.job.status)) this.jobs.delete(id);
  }

  /** Count `bytes` as moved, waiting as long as they should take. */
  private async spend(r: Running, bytes: number) {
    let left = bytes;
    do {
      const running = [...this.jobs.values()].filter((x) => x.job.status === "running").length;
      const rate = this.limit && this.pace ? Math.min(r.rate, this.limit / Math.max(1, running)) : r.rate;
      const step = Math.max(0, Math.min(left, rate / 10 - r.owed));
      left -= step;
      r.owed += step;
      r.job.doneBytes += step;
      if (r.owed >= rate / 10 - 1e-6) {
        r.owed = 0;
        if (this.pace) await sleep(100 * this.pace);
        while (r.job.status === "paused" && !r.cancelled) await sleep(100);
        r.job.bytesPerSec = rate;
        if (!r.cancelled) this.update(r);
      }
      if (r.cancelled) throw new Cancelled();
    } while (left > 0);
  }

  private async conflict(r: Running, c: Conflict): Promise<ConflictAction> {
    if (r.job.policy !== "ask") return r.job.policy;
    r.job.status = "awaiting_conflict";
    r.job.conflict = c;
    r.job.bytesPerSec = 0;
    const answer = new Promise<ConflictAction>((res) => (r.decide = res));
    this.update(r);
    const a = await answer;
    r.decide = null;
    r.job.conflict = null;
    if (a === "cancel") throw new Cancelled();
    r.job.status = "running";
    this.update(r);
    return a;
  }

  private async run(r: Running, src: Space, dst: Space) {
    const { job } = r;
    try {
      await sleep(0);
      job.status = "planning";
      this.update(r);
      if (this.pace) await sleep(200);
      const nodes: DemoNode[] = [];
      for (const p of job.sources) {
        const n = src.find(p);
        if (n) nodes.push(n);
        else job.errors.push({ path: p, message: "It no longer exists." });
      }
      for (const n of nodes) {
        const t = totals(n);
        job.totalFiles += t.files;
        job.totalBytes += t.bytes;
      }
      // Any amount takes about five seconds at most.
      r.rate = Math.max(60 * 1024 * 1024, job.totalBytes / 5);
      if ((job.status as string) !== "paused") job.status = "running";
      this.update(r);
      if (r.again?.what === "move_back") await this.putBack(r, r.again.rec, src, dst);
      else if (r.again?.what === "remove_copies") await this.removeCopies(r, r.again.rec, src);
      else if (r.again) await this.copyAgain(r, r.again.rec, src, dst);
      else if (job.kind === "compress") await this.compress(r, nodes, src, dst);
      else if (r.only) {
        for (const { src: from, dst: to } of r.only.items) {
          const n = src.find(from);
          if (n) await this.item(r, src, n, dst, this.ensureDir(r, dst, parentOf(to)!), baseName(to));
        }
        this.dropEmpty(r, src, [...r.only.dirs].reverse());
      } else {
        const dir = dst.getDir(job.destination);
        for (const n of nodes) await this.item(r, src, n, dst, dir);
      }
      job.doneBytes = Math.min(job.doneBytes, job.totalBytes);
      job.status = job.errors.length ? (job.doneFiles === 0 ? "failed" : "completed_with_errors") : (job.kind === "compress" || job.kind === "remove") && job.warnings.length ? "completed_with_errors" : "completed";
    } catch (e) {
      if (e instanceof Cancelled) job.status = "cancelled";
      else {
        job.status = "failed";
        job.message = (e as { message?: string }).message ?? String(e);
      }
    }
    if (job.status !== "cancelled" && r.failed.items.length === job.errors.length && (!r.again || r.again.what === "copy_again")) job.retryItems = r.failed.items.length;
    this.finish(r);
  }

  private itemFailed(r: Running, path: string, dst: Space, dir: DemoNode, name: string, message: string) {
    const folder = dst.pathOf(dir);
    const sep = folder.includes("\\") ? "\\" : "/";
    r.failed.items.push({ src: path, dst: folder.endsWith(sep) ? folder + name : folder + sep + name });
    r.job.errors.push({ path, message });
  }

  private finish(r: Running) {
    const { job } = r;
    job.queuePlace = null;
    const rec = r.record;
    if (rec && (rec.pairs.length || rec.copies.length || rec.removed.length || (job.kind === "copy" && rec.created.length))) this.onRecord(rec, job.kind, r.again);
    job.doneBytes = Math.round(job.doneBytes);
    job.current = null;
    job.bytesPerSec = 0;
    job.finishedAt = Date.now();
    const { id, kind, providerId, sources, destinationProviderId, destination, status, totalBytes, doneBytes, totalFiles, doneFiles, verifiedFiles, skippedFiles, message, createdAt, finishedAt } = job;
    this.history.unshift({
      id, kind, providerId, sources, destinationProviderId, destination, status, totalBytes, doneBytes, totalFiles, doneFiles, verifiedFiles, skippedFiles, message, createdAt, finishedAt,
      errorCount: job.errors.length,
      issues: [...job.errors.map((x) => ({ ...x, warning: false })), ...job.warnings.map((x) => ({ ...x, warning: true }))],
    });
    this.update(r);
  }

  private async item(r: Running, src: Space, n: DemoNode, dst: Space, dir: DemoNode, as = n.name): Promise<void> {
    const { job, record } = r;
    const path = src.pathOf(n);
    const from = n.parent;
    job.current = path;
    let existing = dst.child(dir, as);
    let name = as;
    if (existing === n) {
      // Same folder: a copy gets a new name, a move has nothing to do.
      if (job.kind === "move") return;
      name = dst.unique(dir, n.name);
      existing = undefined;
    }
    if (existing && existing.dir !== n.dir) {
      this.itemFailed(r, path, dst, dir, as, `"${n.name}" already exists there as a ${existing.dir ? "folder" : "file"}.`);
      return;
    }
    if (n.dir) {
      const root = (x: DemoNode): DemoNode => (x.parent ? root(x.parent) : x);
      if (job.kind === "move" && !existing && root(n) === root(dir)) {
        const t = totals(n);
        src.detach(n);
        n.name = name;
        dst.attach(dir, n);
        record?.pairs.push({ was: path, now: dst.pathOf(n) });
        job.doneFiles += t.files;
        job.verifiedFiles += t.files;
        job.doneBytes += t.bytes;
        this.changed(from);
        this.changed(dir);
        return;
      }
      let target = existing;
      if (!target) {
        target = makeNode(name, true, { modified: n.modified, created: Date.now(), mode: n.mode });
        dst.attach(dir, target);
        record?.created.push(dst.pathOf(target));
        this.changed(dir);
      }
      // Snapshot first, so copying never walks into what it just made.
      for (const k of [...n.children.values()]) await this.item(r, src, k, dst, target);
      if (job.kind === "move" && n.children.size === 0) {
        src.detach(n);
        record?.removed.push(path);
        this.changed(from);
      } else if (job.kind === "move") r.failed.dirs.push(path);
      return;
    }
    if (!this.readable(job.providerId, n)) {
      this.itemFailed(r, path, dst, dir, as, "This file is protected. Enter the archive's password first.");
      return;
    }
    if (existing) {
      const a = await this.conflict(r, {
        source: path, destination: dst.pathOf(existing), sourceSize: n.size, destinationSize: existing.size,
        sourceModified: n.modified, destinationModified: existing.modified, index: job.doneFiles + job.skippedFiles,
      });
      if (a === "skip") {
        job.skippedFiles++;
        job.totalBytes -= n.size;
        return;
      }
      if (a === "keep_both") name = dst.unique(dir, as);
    }
    await this.spend(r, n.size);
    // The destination is only touched once the whole file has "arrived".
    const copy = src.clone(n);
    copy.name = name;
    copy.locked = false;
    const old = dst.child(dir, name);
    if (old) dst.detach(old);
    dst.attach(dir, copy);
    job.doneFiles++;
    job.verifiedFiles++;
    if (this.verify === "always" || (this.verify === "moves" && job.kind === "move")) job.readBackFiles++;
    if (job.kind === "move") {
      src.detach(n);
      if (record) {
        record.pairs.push({ was: path, now: dst.pathOf(copy) });
        if (old) record.replaced++;
      }
      this.changed(from);
    } else if (old) {
      if (record) record.replaced++;
    } else record?.copies.push({ src: path, dst: dst.pathOf(copy), modified: n.modified, size: n.size });
    this.changed(dir);
  }

  private async compress(r: Running, nodes: DemoNode[], src: Space, dst: Space) {
    const { job } = r;
    const cut = job.destination.lastIndexOf("\\");
    const dir = dst.getDir(cut <= 2 ? job.destination.slice(0, cut + 1) : job.destination.slice(0, cut));
    let name = job.destination.slice(cut + 1);
    if (job.totalFiles === 0) {
      job.message = "There were no files to compress.";
      return;
    }
    const existing = dst.child(dir, name);
    if (existing) {
      const a = existing.dir ? "keep_both" : await this.conflict(r, { source: job.sources[0]!, destination: dst.pathOf(existing), sourceSize: null, destinationSize: existing.size, sourceModified: null, destinationModified: existing.modified, index: 0 });
      if (a === "skip") {
        job.message = "Skipped: the archive already exists.";
        return;
      }
      if (a === "keep_both") name = dst.unique(dir, name);
    }
    const archiveSpace = new (src.constructor as typeof Space)("new", new Map(), false);
    const root = makeNode("", true);
    for (const n of nodes) {
      job.current = src.pathOf(n);
      const t = totals(n);
      await this.spend(r, t.bytes);
      archiveSpace.attach(root, archiveSpace.clone(n));
      job.doneFiles += t.files;
      job.verifiedFiles += t.files;
    }
    const format = FORMATS.find(([e]) => name.toLowerCase().endsWith(e))![1];
    const old = dst.child(dir, name);
    if (old) dst.detach(old);
    dst.attach(dir, makeNode(name, false, { size: Math.max(200, Math.round(job.totalBytes * (format === "TAR" ? 1.01 : 0.62))), archive: { root, format } }));
    this.changed(dir);
  }
}
