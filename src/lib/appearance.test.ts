import { describe, expect, it } from "vitest";
import { isAccent, resolveTheme } from "./appearance";

describe("appearance", () => {
  it("follows Windows only when asked to", () => {
    expect(resolveTheme("system", true)).toBe("dark");
    expect(resolveTheme("system", false)).toBe("light");
    expect(resolveTheme("dark", false)).toBe("dark");
    expect(resolveTheme("light", true)).toBe("light");
  });

  it("knows its accents and rejects others", () => {
    expect(isAccent("teal")).toBe(true);
    expect(isAccent("red; background:url(x)")).toBe(false);
    expect(isAccent(undefined)).toBe(false);
  });
});
