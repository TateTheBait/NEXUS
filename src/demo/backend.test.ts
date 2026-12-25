import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { AutomationRule, CompareUpdate, ConnectionState, ConnectOutcome, DuplicateReport, Listing, SearchUpdate, TransferJob } from "../types/nexus";
import { createBackend } from "./backend";
import { md5 } from "./media";

const HOME = "C:\\Users\\Demo";
function setup() {
  const events: { event: string; payload: any }[] = [];
  const b = createBackend((event, payload) => events.push({ event, payload }), 0);
  const call = <T = any>(cmd: string, args: object = {}) => b.invoke(cmd, args) as Promise<T>;
  const names = async (path: string, providerId = "local") => (await call<Listing>("list_directory", { providerId, path })).entries.map((e) => e.name);
  const job = async (id: number) => (await call<TransferJob[]>("transfer_list")).find((j) => j.id === id)!;
  const until = async (id: number, ok: (j: TransferJob) => boolean) => {
    for (let i = 0; i < 200; i++) {
      const j = await job(id);
      if (ok(j)) return j;
      await new Promise((r) => setTimeout(r, 5));
    }
    throw new Error(`transfer stuck: ${JSON.stringify(await job(id))}`);
  };
  const done = (id: number) => until(id, (j) => j.finishedAt != null);
  const web = async () => {
    await call("host_key_trust", { host: "web.example", port: 22 });
    await call("connection_connect", { id: 1 });
  };
  const start = (kind: string, sources: string[], destination: string, policy = "ask", to = "local", from = "local") =>
    call<number>("transfer_start", { kind, providerId: from, sources, destinationProviderId: to, destination, policy });
  return { b, call, names, events, job, until, done, web, start };
}

describe("browser demo backend", () => {
  it("answers every command the interface can send", () => {
    const { b } = setup();
    const src = ["src/lib/ipc.ts", "src/features/workspace/dock.ts", "src/features/workspace/Workspace.tsx"].map((f) => readFileSync(f, "utf8")).join("\n");
    const used = [...src.matchAll(/(?:call(?:<[^\n]*?>)?|invoke)\(\s*"([a-z_]+)"/g)].map((m) => m[1]!);
    expect(used.length).toBeGreaterThan(80);
    expect(used.filter((c) => !b.commands.includes(c))).toEqual([]);
  });

  it("copies a folder, asks about conflicts and keeps both", async () => {
    const { names, done, until, start, call } = setup();
    const j = await done(await start("copy", [`${HOME}\\Documents\\Invoices`], "D:\\"));
    expect(j).toMatchObject({ status: "completed", doneFiles: 3, verifiedFiles: 3 });
    expect(await names("D:\\Invoices")).toHaveLength(3);
    const id = await start("copy", [`${HOME}\\Documents\\Invoices\\Invoice 1040.docx`], "D:\\Invoices");
    await until(id, (x) => x.status === "awaiting_conflict");
    await call("transfer_resolve_conflict", { id, action: "keep_both", applyToRemaining: false });
    expect((await done(id)).status).toBe("completed");
    expect(await names("D:\\Invoices")).toContain("Invoice 1040 (2).docx");
  });

  it("moves, renames, deletes, and refuses unsafe requests", async () => {
    const { names, done, start, call } = setup();
    await done(await start("move", ["D:\\Footage\\Exports"], "E:\\"));
    expect(await names("D:\\Footage")).toEqual(["Harbour shoot"]);
    expect(await names("E:\\Exports")).toHaveLength(3);
    await expect(start("move", ["D:\\Footage"], "D:\\Footage\\Harbour shoot")).rejects.toMatchObject({ kind: "invalid_path" });
    await expect(call("list_directory", { providerId: "local", path: "C:\\Users\\..\\Windows" })).rejects.toMatchObject({ kind: "path_traversal" });
    await expect(call("rename_entry", { providerId: "local", path: "D:\\Footage", newName: "projects" })).rejects.toMatchObject({ kind: "already_exists" });
    await call("rename_entry", { providerId: "local", path: "D:\\Footage", newName: "footage" });
    expect(await names("D:\\")).toContain("footage");
    await expect(call("delete_entries", { providerId: "local", paths: ["E:\\Exports"], permanent: false })).rejects.toMatchObject({ kind: "unsupported" });
    await call("delete_entries", { providerId: "local", paths: ["E:\\Exports"], permanent: true });
    expect(await names("E:\\")).not.toContain("Exports");
  });

  it("undoes newest first: delete, rename, new folder, and a move to another drive", async () => {
    const { call, names, done, start } = setup();
    const before = await names("D:\\Footage");
    const deep = await names("D:\\Footage\\Exports");
    await done(await start("move", ["D:\\Footage\\Exports"], "E:\\"));
    await call("create_folder", { providerId: "local", parent: "D:\\Footage", name: "Fresh" });
    await call("rename_entry", { providerId: "local", path: "D:\\Footage\\Fresh", newName: "Older" });
    await call("delete_entries", { providerId: "local", paths: ["D:\\Footage\\Older"], permanent: false });
    const undo = async () => call("undo_last", { id: (await call("undo_state")).undo.id });
    expect((await undo()).label).toBe('delete of "Older"');
    expect(await names("D:\\Footage")).toContain("Older");
    await undo();
    expect(await names("D:\\Footage")).toContain("Fresh");
    await undo();
    expect((await done((await undo()).jobId)).status).toBe("completed");
    expect((await names("D:\\Footage")).sort()).toEqual([...before].sort());
    expect((await names("D:\\Footage\\Exports")).sort()).toEqual([...deep].sort());
    expect(await names("E:\\")).not.toContain("Exports");
    expect((await call("undo_state")).undo).toBeNull();

    // And all of it again.
    const redo = async () => call("redo_last", { id: (await call("undo_state")).redo.id });
    expect((await done((await redo()).jobId)).status).toBe("completed");
    expect(await names("E:\\")).toContain("Exports");
    expect((await redo()).label).toBe('new folder "Fresh"');
    await redo();
    expect(await names("D:\\Footage")).toContain("Older");
    await redo();
    expect(await names("D:\\Footage")).not.toContain("Older");
    expect((await call("undo_state")).redo).toBeNull();
    await undo();
    await call("create_folder", { providerId: "local", parent: "D:\\Footage", name: "New" });
    expect((await call("undo_state")).redo).toBeNull();
  });

  it("renames many at once, also when names are swapped, and undoes it as one step", async () => {
    const { call, names } = setup();
    const at = "D:\\Footage";
    for (const n of ["one", "two"]) await call("create_folder", { providerId: "local", parent: at, name: n });
    await call("create_folder", { providerId: "local", parent: `${at}\\one`, name: "inside" });
    const items = [{ path: `${at}\\one`, name: "two" }, { path: `${at}\\two`, name: "one" }];
    expect((await call("rename_many", { providerId: "local", items })).renamed).toHaveLength(2);
    expect(await names(`${at}\\two`)).toEqual(["inside"]);
    await expect(call("rename_many", { providerId: "local", items: [{ path: `${at}\\one`, name: "exports" }] })).rejects.toMatchObject({ kind: "already_exists" });
    const top = (await call("undo_state")).undo;
    expect(top.label).toBe("rename of 2 items");
    await call("undo_last", { id: top.id });
    expect(await names(`${at}\\one`)).toEqual(["inside"]);
  });

  it("undoes a copy, keeps what may be the only version, and copies again", async () => {
    const { call, names, done, start } = setup();
    await call("create_folder", { providerId: "local", parent: "E:\\", name: "Backup" });
    const before = await names("E:\\");
    await done(await start("copy", ["D:\\Footage\\Exports"], "E:\\Backup"));
    const copied = await names("E:\\Backup\\Exports");
    const go = async (which: "undo" | "redo") => done((await call(`${which}_last`, { id: (await call("undo_state"))[which].id })).jobId);
    expect(await go("undo")).toMatchObject({ kind: "remove", status: "completed" });
    expect(await names("E:\\Backup")).not.toContain("Exports");
    expect(await go("redo")).toMatchObject({ kind: "copy", status: "completed" });
    expect(await names("E:\\Backup\\Exports")).toEqual(copied);
    expect(await names("E:\\")).toEqual(before);
    await call("delete_entries", { providerId: "local", paths: ["D:\\Footage\\Exports"], permanent: true });
    expect(await go("undo")).toMatchObject({ status: "completed_with_errors", doneFiles: 0 });
    expect(await names("E:\\Backup\\Exports")).toEqual(copied);
  });

  it("only ever connects to the sample servers", async () => {
    const { call, web, names, events } = setup();
    expect((await call<ConnectOutcome>("connection_connect", { id: 1 })).status).toBe("host_key_unknown");
    await expect(names("/", "sftp:1")).rejects.toMatchObject({ kind: "not_connected" });
    await web();
    expect(await names("/var/www/site", "sftp:1")).toContain("index.html");
    expect((await call<ConnectOutcome>("connection_connect", { id: 4 })).status).toBe("connected");
    expect(await names("/", "webdav:4")).toContain("Welcome.txt");
    expect(await call<ConnectOutcome>("connection_connect", { id: 5 })).toMatchObject({ status: "connected", providerId: "ftp:5" });
    expect(await names("/", "ftp:5")).toContain("public_html");
    expect(await call<ConnectOutcome>("connection_connect", { id: 6 })).toMatchObject({ status: "connected", providerId: "s3:6" });
    expect(await names("/", "s3:6")).toContain("sample-photos");
    const real = { id: 0, protocol: "sftp", name: "Mine", host: "files.test", port: 22, username: "me", auth: "password", keyPath: null, startPath: null, rememberSecret: true };
    const saved = await call<{ id: number }>("connection_save", { profile: real, secret: "typed-by-user" });
    await expect(call("connection_connect", { id: saved.id, secret: "typed-by-user" })).rejects.toMatchObject({ kind: "connection_failed" });
    expect((await call("connection_test", { profile: { ...real, id: 1 }, secret: null })).ok).toBe(false);
    expect((await call("connection_test", { profile: { ...real, id: 4, protocol: "webdav", host: "https://real.host/x.example/" }, secret: null })).ok).toBe(false);
    expect((await call<ConnectionState[]>("connections_list")).find((c) => c.id === saved.id)).toMatchObject({ connected: false, hasSavedSecret: false });
    expect(JSON.stringify([events, await call("connections_list")])).not.toContain("typed-by-user");
  });

  it("asks the two-factor question", async () => {
    const { call, events } = setup();
    await call("host_key_trust", { host: "vault.example", port: 22 });
    const attempt = async (answers: string[] | null) => {
      const p = call<ConnectOutcome>("connection_connect", { id: 3 });
      const q = events.filter((e) => e.event === "connections://prompt").at(-1)!;
      await call("connection_prompt_answer", { requestId: q.payload.requestId, answers });
      return p;
    };
    await expect(attempt(["000000"])).rejects.toMatchObject({ kind: "authentication_failed" });
    await expect(attempt(null)).rejects.toMatchObject({ kind: "cancelled" });
    expect((await attempt(["123456"])).status).toBe("connected");
  });

  it("compares the website with the server, then syncs it", async () => {
    const { call, web, done } = setup();
    await web();
    const diffs = async () => {
      const id = await call<number>("compare_start", { leftProvider: "local", leftPath: "D:\\Projects\\Website", rightProvider: "sftp:1", rightPath: "/var/www/site", options: { content: false } });
      return Object.fromEntries((await call<CompareUpdate>("compare_update", { id, from: 0 })).rows.map((r) => [r.rel, r.diff]));
    };
    expect(await diffs()).toMatchObject({ "index.html": "left_newer", "about.html": "same", "robots.txt": "right_only", "images/hero.jpg": "left_only", "notes-not-uploaded.txt": "left_only" });
    const rule = { id: 0, name: "Publish", enabled: true, sourceProvider: "local", sourcePath: "D:\\Projects\\Website", pattern: "", matchCase: false, minAgeMinutes: 0, action: "sync", destProvider: "sftp:1", destPath: "/var/www/site", conflict: "replace_older", intervalMinutes: 0 };
    const saved = await call<AutomationRule>("automation_save", { rule });
    expect(await call("automation_run", { id: saved.id })).toMatchObject({ files: 3 });
    for (const j of await call<TransferJob[]>("transfer_list")) expect((await done(j.id)).status).toBe("completed");
    const after = await diffs();
    expect(Object.values(after).filter((d) => d !== "same")).toEqual(["right_only"]);
  });

  it("queues, reorders, and retries only what failed", async () => {
    const { call, done, job, names, start, until } = setup();
    const file = `${HOME}\\Documents\\Invoices\\Invoice 1040.docx`;
    await done(await start("copy", [file], "E:\\"));
    const held = [await start("copy", [file], "E:\\"), await start("copy", [file], "E:\\")];
    for (const id of held) await until(id, (j) => j.status === "awaiting_conflict");
    const [x, y, z] = [await start("copy", [file], "D:\\"), await start("copy", [file], "D:\\Footage"), await start("copy", [file], "D:\\Footage\\Exports")];
    await call("transfer_reorder", { id: z, by: -1 });
    expect([(await job(x!)).queuePlace, (await job(y!)).queuePlace, (await job(z!)).queuePlace]).toEqual([1, 3, 2]);
    await call("transfer_cancel", { id: x });
    expect(await job(x!)).toMatchObject({ status: "cancelled", queuePlace: null });
    expect((await job(z!)).queuePlace).toBe(1);
    for (const id of held) await call("transfer_resolve_conflict", { id, action: "skip", applyToRemaining: false });
    expect((await done(y!)).status).toBe("completed");

    // A folder is in the way of one file.
    await call("create_folder", { providerId: "local", parent: "E:\\", name: "Invoices" });
    await call("create_folder", { providerId: "local", parent: "E:\\Invoices", name: "Invoice 1040.docx" });
    const first = await done(await start("move", [`${HOME}\\Documents\\Invoices`], "E:\\"));
    expect(first).toMatchObject({ status: "completed_with_errors", doneFiles: 2, retryItems: 1 });
    await call("delete_entries", { providerId: "local", paths: ["E:\\Invoices\\Invoice 1040.docx"], permanent: true });
    const again = await done(await call("transfer_retry", { id: first.id }));
    expect(again).toMatchObject({ status: "completed", totalFiles: 1, doneFiles: 1, retryItems: 0 });
    expect(await names("E:\\Invoices")).toHaveLength(3);
    expect(await names(`${HOME}\\Documents`)).not.toContain("Invoices");
  });

  it("changes ZIP archives, but not other kinds or by moving out of them", async () => {
    const { call } = setup();
    const z = await call("archive_open", { providerId: "local", path: `${HOME}\\Downloads\\Press Kit.zip` });
    expect(z.readOnlyReason).toBeNull();
    await call("create_folder", { providerId: z.providerId, parent: "/", name: "New" });
    const names = async () => (await call("list_directory", { providerId: z.providerId, path: "/" })).entries.map((e: { name: string }) => e.name);
    expect(await names()).toContain("New");
    await call("delete_entries", { providerId: z.providerId, paths: ["/New"], permanent: true });
    expect(await names()).not.toContain("New");
    const first = (await names())[0];
    const move = { kind: "move", providerId: z.providerId, sources: [`/${first}`], destinationProviderId: "local", destination: HOME, policy: "ask" };
    await expect(call("transfer_start", move)).rejects.toMatchObject({ kind: "unsupported" });
  });

  it("opens archives, needs the password, and opens what it compressed", async () => {
    const { call, names, done, start } = setup();
    const z = await call("archive_open", { providerId: "local", path: `${HOME}\\Downloads\\Protected files.zip` });
    const read = () => call("preview_file", { providerId: z.providerId, path: "/budget.csv" });
    await expect(read()).rejects.toMatchObject({ kind: "password_required" });
    expect((await done(await start("copy", ["/budget.csv"], "D:\\", "ask", "local", z.providerId))).status).toBe("failed");
    await expect(call("archive_unlock", { providerId: z.providerId, password: "x" })).rejects.toMatchObject({ kind: "password_required" });
    await call("archive_unlock", { providerId: z.providerId, password: "nexus" });
    expect((await read()).text).toContain("Camera");
    expect((await done(await start("compress", ["D:\\Projects\\Website"], "D:\\site.7z"))).status).toBe("completed");
    const made = await call("archive_open", { providerId: "local", path: "D:\\site.7z" });
    expect(await names("/Website", made.providerId)).toContain("index.html");
    await expect(call("delete_entries", { providerId: made.providerId, paths: ["/Website"], permanent: true })).rejects.toMatchObject({ kind: "unsupported" });
  });

  it("searches by name and content", async () => {
    const { call } = setup();
    const run = async (options: object) => call<SearchUpdate>("search_update", { id: await call("search_start", { providerId: "local", path: HOME, options }), from: 0 });
    expect((await run({ query: "*.docx", matchCase: false, kind: "all" })).total).toBe(3);
    const c = await run({ query: "", content: "invoice", matchCase: false, kind: "all" });
    expect(c.hits.map((h) => h.name)).toContain("todo.md");
    expect(c.hits.every((h) => /invoice/i.test(h.snippet!))).toBe(true);
  });

  it("analyzes sizes and finds duplicates", async () => {
    const { call } = setup();
    const id = await call<number>("analyzer_start", { providerId: "local", path: "D:\\" });
    const total = (await call("analyzer_tree", { id, node: 0, depth: 2, maxChildren: 60 })).size;
    await call("analyzer_duplicates_start", { id, minSize: 1024 * 1024 });
    const d = await call<DuplicateReport>("analyzer_duplicates", { id });
    expect(d.groups[0]!.paths).toEqual(["D:\\Footage\\Harbour shoot\\A001.mov", "D:\\Footage\\Exports\\A001 copy.mov"]);
    await call("analyzer_forget", { id, paths: ["D:\\Footage\\Exports"] });
    const after = (await call("analyzer_tree", { id, node: 0, depth: 2, maxChildren: 60 })).size;
    expect(after).toBeLessThan(total);
    expect((await call<{ bytes: number }[]>("analyzer_categories", { id })).reduce((a, c) => a + c.bytes, 0)).toBe(after);
    expect((await call<DuplicateReport>("analyzer_duplicates", { id })).groups.some((g) => g.paths.some((p) => p.includes("A001")))).toBe(false);
  });

  it("hashes real contents only", async () => {
    expect(md5(new TextEncoder().encode("abc"))).toBe("900150983cd24fb0d6963f7d28e17f72");
    expect(md5(new TextEncoder().encode("a".repeat(119)))).toBe("8a7bd0732ed6a28ce75f6dabc90e1613");
    const { call } = setup();
    await expect(call("checksum_file", { providerId: "local", path: "D:\\Virtual machines\\lab.vhdx", algos: ["sha256"] })).rejects.toMatchObject({ kind: "unsupported" });
  });
});
