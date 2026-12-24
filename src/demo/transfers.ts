// Browser demo only: the transfer queue, run against the in-memory files.
// The steps (plan, conflicts, verify) follow the desktop app; speed is simulated.
import { isFinished, type Conflict, type ConflictAction, type ConflictPolicy, type HistoryEntry, type TransferJob, type TransferKind, type VerifyMode } from "../types/nexus";
import { baseName, parentOf } from "../lib/paths";
import { fail, isWithin, makeNode, totals, type DemoNode, type Space } from "./vfs";

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
const FORMATS: [string, string][] = [[".tar.gz", "TAR.GZ"], [".tar.bz2", "TAR.BZ2"], [".tar.xz", "TAR.XZ"], [".tar.zst", "TAR.ZST"], [".tar", "TAR"], [".7z", "7z"], [".zip", "ZIP"]];

/** What a move did, so it can be put back. */
export interface MoveRecord {
  job: TransferJob;
  pairs: { was: string; now: string }[];
  created: string[];
  removed: string[];
  replaced: number;
}

interface Running {
  job: TransferJob;
  cancelled: boolean;
  decide: ((a: ConflictAction) => void) | null;
  /** Bytes moved since the last pause, for pacing. */
  owed: number;
  rate: number;
  /** Kept for moves the user started. */
  record?: MoveRecord;
  /** This job puts these back. */
  undo?: MoveRecord;
}
class Cancelled extends Error {}

export class DemoTransfers {
  private jobs = new Map<number, Running>();
  private next = 0;
  history: HistoryEntry[] = [];
  verify: VerifyMode = "moves";

  constructor(
    private space: (providerId: string) => Space,
    private emit: (event: string, payload: unknown) => void,
    private changed: (dir: DemoNode | null) => void,
    /** False while an archive's password is missing. */
    private readable: (providerId: string, n: DemoNode) => boolean,
    /** 0 in tests: no waiting. */
    private pace = 1,
    private onMoved: (r: MoveRecord) => void = () => {},
  ) {}

  list = () => [...this.jobs.values()].map((r) => structuredClone(r.job));

  start(kind: TransferKind, providerId: string, sources: string[], destProvider: string, destination: string, policy: ConflictPolicy, byUser = false): number {
    if (sources.length === 0) throw fail("invalid_path", "Nothing was selected to transfer.");
    const src = this.space(providerId);
    const dst = this.space(destProvider);
    if (dst.readOnly) throw fail("unsupported", "Archives are read-only here. Choose a normal folder as the destination.");
    if (kind === "move" && src.readOnly) throw fail("unsupported", "Files can't be moved out of an archive. Copy them instead.");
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
      current: null, bytesPerSec: 0, errors: [], warnings: [], conflict: null, message: null, createdAt: Date.now(), finishedAt: null,
    };
    const r: Running = { job, cancelled: false, decide: null, owed: 0, rate: 1 };
    if (byUser && kind === "move") r.record = { job, pairs: [], created: [], removed: [], replaced: 0 };
    this.jobs.set(job.id, r);
    this.update(r);
    void this.run(r, src, dst);
    return job.id;
  }

  /** Move everything back to where it was, as an ordinary move. */
  startUndo(rec: MoveRecord): number {
    const from = rec.job;
    const src = this.space(from.destinationProviderId);
    const dst = this.space(from.providerId);
    const job: TransferJob = {
      ...structuredClone(from), id: ++this.next, undo: true, providerId: from.destinationProviderId, destinationProviderId: from.providerId, policy: "ask", status: "queued",
      sources: rec.pairs.map((p) => p.now), destination: parentOf(from.sources[0]!) ?? from.sources[0]!,
      totalBytes: 0, doneBytes: 0, totalFiles: 0, doneFiles: 0, verifiedFiles: 0, readBackFiles: 0, skippedFiles: 0, errors: [], warnings: [], message: null, createdAt: Date.now(), finishedAt: null,
    };
    const r: Running = { job, cancelled: false, decide: null, owed: 0, rate: 1, undo: rec };
    this.jobs.set(job.id, r);
    this.update(r);
    void this.run(r, src, dst);
    return job.id;
  }

  private ensureDir(space: Space, path: string): DemoNode {
    if (space.find(path)) return space.getDir(path);
    const dir = this.ensureDir(space, parentOf(path)!);
    const n = makeNode(baseName(path), true);
    space.attach(dir, n);
    this.changed(dir);
    return n;
  }

  private async putBack(r: Running, rec: MoveRecord, src: Space, dst: Space) {
    for (const d of [...rec.removed].reverse()) this.ensureDir(dst, d);
    for (const { was, now } of [...rec.pairs].reverse()) {
      const n = src.find(now);
      if (n) await this.item(r, src, n, dst, this.ensureDir(dst, parentOf(was)!), baseName(was));
    }
    for (const d of [...rec.created].reverse()) {
      const n = src.find(d);
      const parent = n?.parent ?? null;
      if (!n || n.children.size) continue;
      src.detach(n);
      this.changed(parent);
    }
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
  }
  pause(id: number, paused: boolean) {
    const r = this.get(id);
    if (isFinished(r.job.status)) throw fail("unsupported", "This transfer has already finished.");
    if (r.job.status === "awaiting_conflict") return;
    r.job.status = paused ? "paused" : "running";
    r.job.bytesPerSec = 0;
    this.update(r);
  }
  resolve(id: number, action: ConflictAction, rest: boolean) {
    const r = this.get(id);
    if (!r.decide) throw fail("unsupported", "This transfer is not waiting for a decision.");
    if (rest && action !== "cancel") r.job.policy = action;
    r.decide(action);
  }
  retry(id: number) {
    const { job, undo, record } = this.get(id);
    if (!isFinished(job.status) || job.status === "completed") throw fail("unsupported", "Only failed, cancelled or partially completed transfers can be retried.");
    if (undo) return this.startUndo(undo);
    return this.start(job.kind, job.providerId, job.sources, job.destinationProviderId, job.destination, "ask", !!record);
  }
  clearFinished() {
    for (const [id, r] of this.jobs) if (isFinished(r.job.status)) this.jobs.delete(id);
  }

  /** Count `bytes` as moved, waiting as long as they should take. */
  private async spend(r: Running, bytes: number) {
    let left = bytes;
    do {
      const step = Math.min(left, r.rate / 10 - r.owed);
      left -= step;
      r.owed += step;
      r.job.doneBytes += step;
      if (r.owed >= r.rate / 10) {
        r.owed = 0;
        if (this.pace) await sleep(100 * this.pace);
        while (r.job.status === "paused" && !r.cancelled) await sleep(100);
        r.job.bytesPerSec = r.rate;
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
      if (r.undo) await this.putBack(r, r.undo, src, dst);
      else if (job.kind === "compress") await this.compress(r, nodes, src, dst);
      else {
        const dir = dst.getDir(job.destination);
        for (const n of nodes) await this.item(r, src, n, dst, dir);
      }
      job.doneBytes = Math.min(job.doneBytes, job.totalBytes);
      job.status = job.errors.length ? (job.doneFiles === 0 ? "failed" : "completed_with_errors") : job.kind === "compress" && job.warnings.length ? "completed_with_errors" : "completed";
    } catch (e) {
      if (e instanceof Cancelled) job.status = "cancelled";
      else {
        job.status = "failed";
        job.message = (e as { message?: string }).message ?? String(e);
      }
    }
    if (r.record && (r.record.pairs.length || r.record.removed.length)) this.onMoved(r.record);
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
      job.errors.push({ path, message: `"${n.name}" already exists there as a ${existing.dir ? "folder" : "file"}.` });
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
      }
      return;
    }
    if (!this.readable(job.providerId, n)) {
      job.errors.push({ path, message: "This file is protected. Enter the archive's password first." });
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
    }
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
