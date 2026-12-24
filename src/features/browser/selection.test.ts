import { describe, expect, it } from "vitest";
import type { ClipboardState } from "../../stores/ui";
import { currentClip } from "./actions";
import { clickSelect, moveSelect, typeAhead } from "./selection";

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

describe("type to jump", () => {
  const names = ["Archive", "readme.md", "Report.docx", "rest.zip", "Zebra"];
  it("steps through a letter, narrows with more, and wraps", () => {
    expect(typeAhead(names, -1, "r")).toBe(1);
    expect(typeAhead(names, 1, "r")).toBe(2);
    expect(typeAhead(names, 2, "rr")).toBe(3);
    expect(typeAhead(names, 3, "r")).toBe(1);
    expect(typeAhead(names, 1, "re")).toBe(1);
    expect(typeAhead(names, 1, "rep")).toBe(2);
    expect(typeAhead(names, 0, "x")).toBe(-1);
    expect(typeAhead([], -1, "a")).toBe(-1);
  });
});

describe("what Paste uses", () => {
  const own: ClipboardState = { mode: "cut", providerId: "local", paths: ["C:\\a"], shared: true, sequence: 5 };
  const server: ClipboardState = { mode: "copy", providerId: "sftp:1", paths: ["/a"], shared: false, sequence: 5 };
  it("is whatever was copied last, here or in another program", () => {
    expect(currentClip(own, { sequence: 5, files: { paths: ["C:\\a"], cut: true } })).toBe(own);
    expect(currentClip(own, { sequence: 6, files: { paths: ["D:\\b"], cut: false } })).toMatchObject({ mode: "copy", providerId: "local", paths: ["D:\\b"] });
    expect(currentClip(null, { sequence: 6, files: { paths: ["D:\\b"], cut: true } })).toMatchObject({ mode: "cut" });
    expect(currentClip(own, { sequence: 6, files: null })).toBeNull(); // Explorer already moved them
    expect(currentClip(server, { sequence: 6, files: null })).toBe(server); // only text was copied since
    expect(currentClip(server, null)).toBe(server);
    expect(currentClip(null, { sequence: 1, files: null })).toBeNull();
  });
});
