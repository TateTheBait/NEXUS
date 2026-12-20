import { describe, expect, it } from "vitest";
import { breadcrumbs, baseName, parentOf, samePath } from "./paths";
import { formatBytes } from "./format";
import { filterEntries, sortEntries } from "./sort";
import { categoryOf } from "./fileCategory";
import { toNexusError } from "./ipc";
import type { Entry } from "../types/nexus";

const e = (name: string, kind: Entry["kind"], extra: Partial<Entry> = {}): Entry => ({
  name,
  path: `C:\\x\\${name}`,
  kind,
  size: kind === "file" ? 10 : null,
  modified: 0,
  created: 0,
  extension: kind === "file" ? (name.split(".").pop() ?? null) : null,
  hidden: false,
  system: false,
  readonly: false,
  ...extra,
});

describe("breadcrumbs", () => {
  it("splits drive paths", () => {
    expect(breadcrumbs("C:\\Users\\me")).toEqual([
      { label: "C:", path: "C:\\" },
      { label: "Users", path: "C:\\Users" },
      { label: "me", path: "C:\\Users\\me" },
    ]);
    expect(breadcrumbs("D:\\")).toEqual([{ label: "D:", path: "D:\\" }]);
  });
  it("treats server\\share as the UNC root", () => {
    expect(breadcrumbs("\\\\nas\\media\\films")).toEqual([
      { label: "\\\\nas\\media", path: "\\\\nas\\media\\" },
      { label: "films", path: "\\\\nas\\media\\films" },
    ]);
  });
  it("gives a base name", () => {
    expect(baseName("C:\\Users\\me")).toBe("me");
    expect(baseName("C:\\")).toBe("C:");
    expect(parentOf("C:\\Users\\me")).toBe("C:\\Users");
    expect(parentOf("C:\\Users")).toBe("C:\\");
    expect(parentOf("C:\\")).toBeNull();
    expect(parentOf("\\\\nas\\media\\")).toBeNull();
  });
});

describe("formatBytes", () => {
  it("uses binary units", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(1023)).toBe("1023 B");
    expect(formatBytes(1024)).toBe("1.0 KB");
    expect(formatBytes(1536 * 1024 * 1024)).toBe("1.5 GB");
    expect(formatBytes(null)).toBe("—");
  });
});

describe("sortEntries", () => {
  const items = [e("b.txt", "file", { size: 5 }), e("Zeta", "directory"), e("a10.txt", "file", { size: 50 }), e("a2.txt", "file", { size: 1 }), e("alpha", "directory")];
  it("puts folders first and sorts naturally", () => {
    expect(sortEntries(items, { key: "name", dir: "asc" }).map((x) => x.name)).toEqual(["alpha", "Zeta", "a2.txt", "a10.txt", "b.txt"]);
  });
  it("keeps folders first when descending", () => {
    expect(sortEntries(items, { key: "size", dir: "desc" }).map((x) => x.name)).toEqual(["alpha", "Zeta", "a10.txt", "b.txt", "a2.txt"]);
  });
  it("filters hidden and by name", () => {
    const withHidden = [...items, e("secret", "file", { hidden: true })];
    expect(filterEntries(withHidden, "", false)).toHaveLength(5);
    expect(filterEntries(withHidden, "", true)).toHaveLength(6);
    expect(filterEntries(withHidden, "A1", false).map((x) => x.name)).toEqual(["a10.txt"]);
  });
});

describe("categoryOf", () => {
  it("classifies by extension", () => {
    expect(categoryOf("JPG", false)).toBe("image");
    expect(categoryOf("zip", false)).toBe("archive");
    expect(categoryOf(null, true)).toBe("folder");
    expect(categoryOf("weird", false)).toBe("other");
  });
});

describe("toNexusError", () => {
  it("passes typed errors through and wraps unknown ones", () => {
    expect(toNexusError({ kind: "not_found", message: "gone" }).kind).toBe("not_found");
    const wrapped = toNexusError("boom");
    expect(wrapped.kind).toBe("internal");
    expect(wrapped.detail).toBe("boom");
  });
});

import { validateName } from "./names";
describe("validateName", () => {
  it("matches backend rules", () => {
    for (const ok of ["report.pdf", ".gitignore", "日本語"]) expect(validateName(ok)).toBeNull();
    for (const bad of ["", "..", "a/b", "x:y", "trail.", "CON", "lpt1.txt"]) expect(validateName(bad)).not.toBeNull();
  });
});

import { dropKind } from "../features/browser/actions";
const L = (path: string) => ({ providerId: "local", path });
const S = (path: string) => ({ providerId: "sftp:1", path });
describe("dropKind", () => {
  it("copies between different storage, moves within one server", () => {
    expect(dropKind(L("C:\\a\\f.txt"), S("/home"), { ctrl: false, shift: false })).toBe("copy");
    expect(dropKind(S("/home/a"), L("C:\\b"), { ctrl: false, shift: false })).toBe("copy");
    expect(dropKind(S("/home/a"), S("/srv"), { ctrl: false, shift: false })).toBe("move");
    expect(dropKind(S("/home/a"), { providerId: "sftp:2", path: "/srv" }, { ctrl: false, shift: false })).toBe("copy");
  });
  it("moves within a drive, copies across, modifiers override", () => {
    expect(dropKind(L("C:\\a\\f.txt"), L("C:\\b"), { ctrl: false, shift: false })).toBe("move");
    expect(dropKind(L("C:\\a\\f.txt"), L("E:\\b"), { ctrl: false, shift: false })).toBe("copy");
    expect(dropKind(L("C:\\a\\f.txt"), L("C:\\b"), { ctrl: true, shift: false })).toBe("copy");
    expect(dropKind(L("C:\\a\\f.txt"), L("E:\\b"), { ctrl: false, shift: true })).toBe("move");
    expect(dropKind(L("\\\\nas\\a\\x"), L("\\\\nas\\a\\y"), { ctrl: false, shift: false })).toBe("move");
    expect(dropKind(L("\\\\nas\\a\\x"), L("\\\\nas\\b\\y"), { ctrl: false, shift: false })).toBe("copy");
  });
});

describe("server (POSIX) paths", () => {
  it("breaks into crumbs from the root", () => {
    expect(breadcrumbs("/home/me/docs")).toEqual([
      { label: "/", path: "/" },
      { label: "home", path: "/home" },
      { label: "me", path: "/home/me" },
      { label: "docs", path: "/home/me/docs" },
    ]);
    expect(breadcrumbs("/")).toEqual([{ label: "/", path: "/" }]);
    expect(parentOf("/home/me")).toBe("/home");
    expect(parentOf("/home")).toBe("/");
    expect(parentOf("/")).toBeNull();
    expect(baseName("/home/me/a.txt")).toBe("a.txt");
  });
  it("compares case-sensitively, unlike Windows paths", () => {
    expect(samePath("/home/Me", "/home/me")).toBe(false);
    expect(samePath("/home/me/", "/home/me")).toBe(true);
    expect(samePath("C:\\Users\\ME\\", "c:\\users\\me")).toBe(true);
  });
});
