import { describe, expect, it } from "vitest";
import { describeRule, newRule, ruleProblem, withAction } from "./rules";

describe("automation rules (form)", () => {
  const ok = { ...newRule({ providerId: "local", path: "C:\\Users\\me\\Downloads" }), name: "PDFs", pattern: "*.pdf", destPath: "D:\\Docs" };

  it("starts safe: move, skip clashes, by hand only", () => {
    const r = newRule();
    expect([r.action, r.conflict, r.intervalMinutes, r.minAgeMinutes]).toEqual(["move", "skip", 0, 5]);
  });

  it("explains what's missing", () => {
    expect(ruleProblem(ok)).toBeNull();
    expect(ruleProblem({ ...ok, name: " " })).toMatch(/name/);
    expect(ruleProblem({ ...ok, pattern: "" })).toMatch(/which files/);
    expect(ruleProblem({ ...ok, destPath: "c:\\users\\me\\downloads\\" })).toMatch(/same folder/);
    expect(ruleProblem({ ...ok, minAgeMinutes: -1 })).toMatch(/Wait/);
  });

  it("describes a rule in one line", () => {
    expect(describeRule({ ...ok, intervalMinutes: 60 }, (_p, path) => path)).toBe("Move “*.pdf” from C:\\Users\\me\\Downloads to D:\\Docs, every hour");
  });
});

describe("sync rules", () => {
  it("keep a valid conflict choice when the action changes, and need no pattern", () => {
    const r = { ...newRule(), name: "Mirror", sourcePath: "C:\\a", destPath: "D:\\b", conflict: "keep_both" as const };
    const s = withAction(r, "sync");
    expect(s.conflict).toBe("skip");
    expect(ruleProblem(s)).toBeNull();
    const back = withAction({ ...s, conflict: "replace_older" }, "copy");
    expect(back.conflict).toBe("skip");
    expect(describeRule({ ...s, conflict: "replace_older", intervalMinutes: 60 }, (_, p) => p)).toBe("Sync C:\\a → D:\\b, replacing older copies, every hour");
  });
});
