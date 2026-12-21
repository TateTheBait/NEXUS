import { describe, expect, it } from "vitest";
import type { Entry } from "../types/nexus";
import { canThumbnail, iconBucket, iconKey } from "./systemIcons";

const e = (name: string, extra: Partial<Entry> = {}): Entry => ({
  name,
  path: `C:\\x\\${name}`,
  kind: "file",
  size: 1000,
  modified: 1,
  created: 1,
  extension: null,
  hidden: false,
  system: false,
  readonly: false,
  ...extra,
});

describe("system icons", () => {
  it("uses the file's own icon only for programs and shortcuts on Windows paths", () => {
    expect(iconKey("local", e("App.EXE"), false)).toBe("file:c:\\x\\app.exe");
    expect(iconKey("smb:1", e("go.lnk"), false)).toBe("file:c:\\x\\go.lnk");
    expect(iconKey("sftp:1", e("App.exe"), false)).toBe("ext:exe");
    expect(iconKey("local", e("notes.TXT"), false)).toBe("ext:txt");
    expect(iconKey("archive:3", e("dir", { kind: "directory" }), true)).toBe("folder");
    expect(iconKey("local", e("Docs", { kind: "directory" }), true)).toBe("dir:c:\\x\\docs");
  });
  it("buckets sizes like the backend", () => {
    expect([12, 16, 18, 32, 48, 200].map(iconBucket)).toEqual([16, 16, 32, 32, 256, 256]);
  });
  it("never thumbnails online-only, huge or non-image files", () => {
    expect(canThumbnail(e("a.jpg"))).toBe(true);
    expect(canThumbnail(e("a.jpg", { onlineOnly: true }))).toBe(false);
    expect(canThumbnail(e("a.jpg", { size: 50 * 1024 * 1024 }))).toBe(false);
    expect(canThumbnail(e("a.psd"))).toBe(false);
  });
});
