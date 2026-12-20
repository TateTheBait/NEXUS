import { describe, expect, it } from "vitest";
import { clickSelect, moveSelect } from "./selection";

const P = ["a", "b", "c", "d", "e"];
const none = { selection: [], anchor: null, cursor: null };

describe("selection model", () => {
  it("click selects one, ctrl toggles, shift selects range from anchor", () => {
    let s = clickSelect(P, none, "b", { shift: false, ctrl: false });
    expect(s.selection).toEqual(["b"]);
    s = clickSelect(P, s, "d", { shift: true, ctrl: false });
    expect(s.selection).toEqual(["b", "c", "d"]);
    s = clickSelect(P, s, "a", { shift: true, ctrl: false }); // anchor stays at b
    expect(s.selection).toEqual(["a", "b"]);
    s = clickSelect(P, s, "e", { shift: false, ctrl: true });
    expect(s.selection).toEqual(["a", "b", "e"]);
    s = clickSelect(P, s, "a", { shift: false, ctrl: true });
    expect(s.selection).toEqual(["b", "e"]);
  });

  it("arrow keys move the cursor; shift extends from the fixed anchor", () => {
    let s = moveSelect(P, none, 1, false);
    expect(s).toEqual({ selection: ["b"], anchor: "b", cursor: "b" });
    s = moveSelect(P, s, 2, true);
    s = moveSelect(P, s, 3, true);
    expect(s.selection).toEqual(["b", "c", "d"]);
    s = moveSelect(P, s, 0, true);
    expect(s.selection).toEqual(["a", "b"]);
    expect(moveSelect(P, s, 99, false).cursor).toBe("e");
    expect(moveSelect([], s, 0, false)).toBe(s);
  });
});
