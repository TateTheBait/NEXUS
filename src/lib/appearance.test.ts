import { describe, expect, it } from "vitest";
import { ACCENTS, isAccent, resolveTheme } from "./appearance";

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

  // White text sits on accent buttons: keep each shade at a contrast of at least 3:1 (WCAG for large/bold UI text).
  it("keeps white text readable on every accent", () => {
    const lum = (hex: string) => {
      const c = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
      return 0.2126 * c[0]! + 0.7152 * c[1]! + 0.0722 * c[2]!;
    };
    for (const a of Object.values(ACCENTS)) for (const hex of [a.dark, a.light]) expect(1.05 / (lum(hex) + 0.05)).toBeGreaterThanOrEqual(3);
  });
});
