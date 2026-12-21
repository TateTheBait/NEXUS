import { describe, expect, it } from "vitest";
import type { CompareRow } from "../../types/nexus";
import { joinRel, matches, planCopy } from "./compare";

const side = (size = 1, modified = 0) => ({ isDir: false, size, modified });
const row = (rel: string, diff: CompareRow["diff"], left = true, right = true): CompareRow => ({ rel, diff, left: left ? side() : null, right: right ? side() : null, note: null });

describe("folder comparison", () => {
  it("joins relative paths in each provider's style", () => {
    expect(joinRel("local", "C:\\Data", "a/b.txt")).toBe("C:\\Data\\a\\b.txt");
    expect(joinRel("local", "D:\\", "x")).toBe("D:\\x");
    expect(joinRel("sftp:1", "/home/me", "a/b.txt")).toBe("/home/me/a/b.txt");
    expect(joinRel("sftp:1", "/", "a")).toBe("/a");
    expect(joinRel("sftp:1", "/srv", "")).toBe("/srv");
  });

  it("filters", () => {
    expect(matches("differences", "same")).toBe(false);
    expect(matches("differences", "left_only")).toBe(true);
    expect(matches("newer", "right_newer")).toBe(true);
    expect(matches("left_only", "right_only")).toBe(false);
  });

  it("plans copies per destination folder and counts replacements", () => {
    const rows = [row("new.txt", "left_only", true, false), row("sub/changed.txt", "left_newer"), row("sub/deep/x.txt", "left_only", true, false), row("only-right.txt", "right_only", false, true), row("same.txt", "same"), row("kind", "kind_mismatch")];
    const p = planCopy(rows, "to_right", { providerId: "local", path: "C:\\L" }, { providerId: "sftp:1", path: "/r" });
    expect(p.groups).toEqual([
      { destination: "/r", sources: ["C:\\L\\new.txt"] },
      { destination: "/r/sub", sources: ["C:\\L\\sub\\changed.txt"] },
      { destination: "/r/sub/deep", sources: ["C:\\L\\sub\\deep\\x.txt"] },
    ]);
    expect(p.replaces).toBe(1);
    expect(p.ignored).toBe(3);
    const back = planCopy(rows, "to_left", { providerId: "local", path: "C:\\L" }, { providerId: "sftp:1", path: "/r" });
    expect(back.groups.flatMap((g) => g.sources)).toEqual(["/r/sub/changed.txt", "/r/only-right.txt"]);
  });
});
