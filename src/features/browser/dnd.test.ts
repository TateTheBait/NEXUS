import { afterEach, describe, expect, it, vi } from "vitest";
import { draggedItems, dragsNatively, filesFromOutside, NEXUS_MIME, setDrag } from "./dnd";

const files = { types: ["Files"] };
const own = { types: [NEXUS_MIME, "text/plain"] };
const drag = { providerId: "local", paths: ["C:\\a"], sourceFolder: "C:\\", folders: [] };
const desktop = () => vi.stubGlobal("chrome", { webview: { postMessageWithAdditionalObjects: () => {} } });

describe("drag and drop with other programs", () => {
  afterEach(() => {
    setDrag(null);
    vi.unstubAllGlobals();
  });

  it("tells NEXUS items from files of other programs", () => {
    desktop();
    expect(filesFromOutside(files)).toBe(true);
    expect(filesFromOutside({ types: ["text/plain"] })).toBe(false);
    setDrag({ ...drag, native: true });
    expect(draggedItems(files)?.paths).toEqual(["C:\\a"]);
    expect(filesFromOutside(files)).toBe(false);
  });

  it("never mistakes a drop from outside for an earlier drag that wasn't cleared", () => {
    desktop();
    setDrag(drag);
    expect(draggedItems(own)).toEqual(drag);
    expect(draggedItems(files)).toBeNull();
    expect(filesFromOutside(files)).toBe(true);
  });

  it("only drags real files, and only in the desktop app", () => {
    expect(dragsNatively("local")).toBe(false);
    expect(filesFromOutside(files)).toBe(false);
    desktop();
    expect(dragsNatively("local")).toBe(true);
    expect(dragsNatively("smb:2")).toBe(true);
    expect(dragsNatively("sftp:1")).toBe(false);
    expect(dragsNatively("archive:1")).toBe(false);
  });
});
