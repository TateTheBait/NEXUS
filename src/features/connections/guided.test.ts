import { describe, expect, it } from "vitest";
import { GOALS, hostProblem, planFor, stepProblem, stepsFor, type GuidedFields } from "./guided";

const base: GuidedFields = { protocol: "sftp", host: "", port: "22", username: "", auth: "password", keyPath: "", startPath: "" };

describe("guided connect", () => {
  it("picks the protocol from the goal and is honest about the rest", () => {
    expect(planFor("nas").protocol).toBe("smb");
    expect(planFor("server").protocol).toBe("sftp");
    expect(planFor("hosting").protocol).toBe("sftp");
    expect(planFor("webdav").protocol).toBe("webdav");
    expect(planFor("ftp").protocol).toBe("ftps");
    for (const g of ["onedrive", "google_drive", "dropbox", "other"] as const) expect(planFor(g).protocol).toBeNull();
    expect(planFor("s3").protocol).toBe("s3");
    expect(GOALS.map((g) => g.id)).toContain("s3");
  });

  it("can't move on from a goal NEXUS can't connect to", () => {
    expect(stepProblem("goal", base, null)).toMatch(/Choose/);
    expect(stepProblem("goal", base, "dropbox")).toMatch(/can't connect/);
    expect(stepProblem("goal", base, "server")).toBeNull();
  });

  it("offers cloud drives only when this build can sign in", () => {
    expect(planFor("dropbox", ["onedrive"]).protocol).toBeNull();
    expect(planFor("dropbox", ["dropbox"]).protocol).toBe("dropbox");
    expect(stepsFor("dropbox", "dropbox")).toEqual(["goal", "finish"]);
    expect(planFor("google_drive", ["google_drive"]).protocol).toBe("google_drive");
    expect(stepsFor("google_drive", "google_drive")).toEqual(["goal", "finish"]);
    expect(planFor("onedrive", ["onedrive"]).protocol).toBe("onedrive");
    expect(stepProblem("goal", base, "onedrive", ["onedrive"])).toBeNull();
    expect(stepProblem("goal", base, "onedrive")).toMatch(/can't connect/);
    expect(stepsFor("onedrive", "onedrive")).toEqual(["goal", "finish"]);
    expect(stepsFor("sftp", "server")).toHaveLength(4);
  });

  it("explains common address mistakes", () => {
    expect(hostProblem("sftp://files.example.com", "sftp")).toMatch(/without sftp/);
    expect(hostProblem("me@files.example.com", "sftp")).toMatch(/user name separately/);
    expect(hostProblem("nas\\media", "smb")).toMatch(/shared folder/);
    expect(hostProblem("files.example.com", "sftp")).toBeNull();
    expect(hostProblem("192.168.1.20", "smb")).toBeNull();
  });

  it("checks FTP addresses and ports", () => {
    const ftp = { ...base, protocol: "ftp" as const, host: "ftp.example.com", port: "21" };
    expect(stepProblem("where", ftp, "ftp")).toBeNull();
    expect(stepProblem("where", { ...ftp, port: "990" }, "ftp")).toMatch(/encrypted/);
    expect(stepProblem("where", { ...ftp, protocol: "ftps", port: "990" }, "ftp")).toBeNull();
    expect(stepProblem("where", { ...ftp, port: "x" }, "ftp")).toMatch(/usually 21/);
    expect(hostProblem("ftp://ftp.example.com", "ftps")).toMatch(/without ftp:/);
  });

  it("takes a whole WebDAV address", () => {
    const dav = { ...base, protocol: "webdav" as const, port: "443", host: "https://cloud.example.com/remote.php/dav/files/me/" };
    expect(stepProblem("where", dav, "webdav")).toBeNull();
    expect(hostProblem("cloud.example.com/dav/a@b", "webdav")).toBeNull();
    expect(hostProblem("ftp://x", "webdav")).toMatch(/https/);
    expect(hostProblem("https://me:pw@x/", "webdav")).toMatch(/user name out/);
    expect(hostProblem("https://x/apps/files?dir=1", "webdav")).toMatch(/web page/);
    expect(stepProblem("signin", dav, "webdav")).toMatch(/user name/);
  });

  it("takes an S3 endpoint and tells the two keys apart", () => {
    const s3 = { ...base, protocol: "s3" as const, port: "443", host: "https://s3.eu-central-1.amazonaws.com" };
    expect(stepProblem("where", s3, "s3")).toBeNull();
    expect(hostProblem("nas:9000", "s3")).toBeNull();
    expect(hostProblem("s3://bucket", "s3")).toMatch(/https/);
    expect(hostProblem("https://key:secret@x", "s3")).toMatch(/key out/);
    expect(stepProblem("signin", s3, "s3")).toMatch(/access key ID/);
    expect(stepProblem("signin", { ...s3, username: "wJalr/K7MDENG" }, "s3")).toMatch(/other box/);
    expect(stepProblem("signin", { ...s3, username: "AKIAIOSFODNN7EXAMPLE" }, "s3")).toBeNull();
  });

  it("validates each step", () => {
    expect(stepProblem("where", { ...base, host: "h", port: "70000" }, "server")).toMatch(/port/);
    expect(stepProblem("where", { ...base, host: "h" }, "server")).toBeNull();
    const smb = { ...base, protocol: "smb" as const, auth: "windows" as const, port: "445" };
    expect(stepProblem("where", { ...smb, host: "nas" }, "nas")).toMatch(/shared folder/);
    expect(stepProblem("signin", smb, "nas")).toBeNull();
    expect(stepProblem("signin", { ...smb, auth: "password" }, "nas")).toMatch(/user name/);
    expect(stepProblem("signin", { ...base, username: "me", auth: "private_key" }, "server")).toMatch(/key/);
    expect(stepProblem("signin", { ...base, username: "me", auth: "agent" }, "server")).toBeNull();
  });
});
