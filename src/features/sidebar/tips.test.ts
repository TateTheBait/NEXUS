import { describe, expect, it } from "vitest";
import { shuffledOrder, TIPS } from "./tips";

describe("shuffledOrder", () => {
  it("contains every tip once", () => {
    const o = shuffledOrder(TIPS.length);
    expect([...o].sort((a, b) => a - b)).toEqual(TIPS.map((_, i) => i));
  });
  it("never starts a new round with the tip just shown", () => {
    for (let k = 0; k < 50; k++) expect(shuffledOrder(5, 3)[0]).not.toBe(3);
    // Even when the shuffle itself would put it first.
    expect(shuffledOrder(3, 2, () => 0.999)[0]).not.toBe(2);
  });
  it("handles one or no tips", () => {
    expect(shuffledOrder(1, 0)).toEqual([0]);
    expect(shuffledOrder(0)).toEqual([]);
  });
});

describe("TIPS", () => {
  it("are short enough for the sidebar and not repeated", () => {
    expect(new Set(TIPS).size).toBe(TIPS.length);
    for (const t of TIPS) expect(t.length).toBeLessThanOrEqual(110);
  });
});
