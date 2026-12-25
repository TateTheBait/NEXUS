import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { ACCENTS } from "./appearance";

// The colours as they are in styles.css, held to WCAG 2.2 AA: 4.5:1 for text, 3:1 for icons and
// the edges of fields.
const css = readFileSync("src/styles.css", "utf8");
const block = (from: string, to: string) => Object.fromEntries([...css.slice(css.indexOf(from), css.indexOf(to)).matchAll(/--([\w-]+): (#[0-9a-f]{6})/g)].map((m) => [m[1]!, m[2]!]));
const dark = block(":root", ".light {");
const light = { ...dark, ...block(".light {", ".density-compact") };

const parts = (h: string) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16));
const mix = (a: string, b: string, t: number) => "#" + parts(a).map((v, i) => Math.round(v * t + parts(b)[i]! * (1 - t)).toString(16).padStart(2, "0")).join("");
function lum(h: string) {
  const c = parts(h).map((v) => v / 255).map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * c[0]! + 0.7152 * c[1]! + 0.0722 * c[2]!;
}
const contrast = (a: string, b: string) => {
  const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
  return (x! + 0.05) / (y! + 0.05);
};

describe.each([
  ["dark", dark, 0.16],
  ["light", light, 0.14],
] as const)("the %s theme", (name, c, soft) => {
  const accents = Object.values(ACCENTS);
  const shade = (a: (typeof accents)[number]) => (name === "dark" ? a.dark : a.light);
  const plain = ["bg-0", "bg-1", "bg-2", "bg-3"].map((k) => c[k]!);
  // Every plain background, and a selected row in every accent, in a pane and in a dialog.
  const all = [...plain, ...accents.flatMap((a) => ["bg-1", "bg-2"].map((k) => mix(shade(a), c[k]!, soft)))];
  const worst = (color: string, on: string[]) => Math.min(...on.map((b) => contrast(color, b)));

  it.each(["text-1", "text-2", "text-3", "success", "warning", "danger", "network", "analysis", "neutral"])("%s is readable everywhere", (k) => {
    expect(worst(c[k]!, all)).toBeGreaterThanOrEqual(4.5);
  });
  it("accents are readable as text, and under white text", () => {
    for (const a of accents) {
      expect(worst(name === "dark" ? a.darkText : a.lightText, all), a.name).toBeGreaterThanOrEqual(4.5);
      expect(contrast("#ffffff", a.light), a.name).toBeGreaterThanOrEqual(4.5);
      expect(worst(shade(a), plain), a.name).toBeGreaterThanOrEqual(3); // focus outlines
    }
    expect(contrast("#ffffff", c["danger-fill"]!)).toBeGreaterThanOrEqual(4.5);
  });
  it("file icons and field edges can be seen", () => {
    for (const k of Object.keys(c).filter((k) => k.startsWith("cat-"))) expect(worst(c[k]!, all), k).toBeGreaterThanOrEqual(3);
    expect(worst(c.field!, plain.slice(0, 3))).toBeGreaterThanOrEqual(3);
  });
  it("hidden items stay readable although they are paler", () => {
    for (const k of ["text-1", "text-2"]) for (const b of plain.slice(1, 3)) expect(contrast(mix(c[k]!, b, 0.8), b)).toBeGreaterThanOrEqual(4.5);
  });
});
