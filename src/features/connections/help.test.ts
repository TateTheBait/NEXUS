import { describe, expect, it } from "vitest";
import { hostKeyFileFor, isUnencrypted, parseDavAddress, parseQuickAddress, sendsInTheClear, parseS3Address, parseUncAddress } from "./help";
import { connectionIdOf, usesWindowsPaths } from "../../types/nexus";

describe("parseQuickAddress", () => {
  it("reads user, host, port and path", () => {
    expect(parseQuickAddress("me@files.example.com")).toEqual({ host: "files.example.com", port: undefined, username: "me", startPath: undefined });
    expect(parseQuickAddress("sftp://me@10.0.0.5:2222/var/www")).toEqual({ host: "10.0.0.5", port: 2222, username: "me", startPath: "/var/www" });
    expect(parseQuickAddress("ftp://me@ftp.example.com/site")).toEqual({ host: "ftp.example.com", port: undefined, username: "me", startPath: "/site" });
    expect(parseQuickAddress("nas.local:22")).toEqual({ host: "nas.local", port: 22, username: undefined, startPath: undefined });
    expect(parseQuickAddress("me@[fe80::1]:22")).toEqual({ host: "fe80::1", port: 22, username: "me", startPath: undefined });
  });
  it("rejects junk", () => {
    expect(parseQuickAddress("")).toBeNull();
    expect(parseQuickAddress("two words")).toBeNull();
    expect(parseQuickAddress("host:70000")).toBeNull();
  });
});

describe("WebDAV addresses", () => {
  it("are told apart from others, and unencrypted ones are noticed", () => {
    expect(parseDavAddress(" https://cloud.example/dav ")).toBe("https://cloud.example/dav");
    expect(parseDavAddress("sftp://me@host")).toBeNull();
    expect(parseDavAddress("https://")).toBeNull();
    expect([isUnencrypted("http://nas/"), isUnencrypted("DAV://nas/"), isUnencrypted("https://nas/"), isUnencrypted("nas/dav")]).toEqual([true, true, false, false]);
    expect(["ftp", "ftps", "sftp"].map((protocol) => sendsInTheClear({ protocol, host: "x" }))).toEqual([true, false, false]);
    expect(sendsInTheClear({ protocol: "webdav", host: "http://nas/" })).toBe(true);
    expect([connectionIdOf("webdav:4"), connectionIdOf("ftp:5")]).toEqual([4, 5]);
    expect(usesWindowsPaths("ftp:5")).toBe(false);
    expect(usesWindowsPaths("webdav:4")).toBe(false);
  });
});

describe("hostKeyFileFor", () => {
  it("names the usual OpenSSH host key file", () => {
    expect(hostKeyFileFor("ssh-ed25519")).toBe("/etc/ssh/ssh_host_ed25519_key.pub");
    expect(hostKeyFileFor("ecdsa-sha2-nistp256")).toBe("/etc/ssh/ssh_host_ecdsa_key.pub");
    expect(hostKeyFileFor("rsa-sha2-512")).toBe("/etc/ssh/ssh_host_rsa_key.pub");
  });
});

describe("parseUncAddress", () => {
  it("splits server and share path", () => {
    expect(parseUncAddress("\\\\nas\\media")).toEqual({ host: "nas", share: "media" });
    expect(parseUncAddress("  \\\\192.168.1.20\\media\\films\\ ")).toEqual({ host: "192.168.1.20", share: "media\\films" });
    expect(parseUncAddress("smb://nas/media/films")).toEqual({ host: "nas", share: "media\\films" });
    expect(parseUncAddress("\\\\nas")).toEqual({ host: "nas", share: "" });
  });
  it("ignores things that are not network paths", () => {
    expect(parseUncAddress("user@server")).toBeNull();
    expect(parseUncAddress("C:\\Users")).toBeNull();
    expect(parseUncAddress("\\\\")).toBeNull();
  });
});

describe("connection provider ids", () => {
  it("recognises SFTP and SMB connections", () => {
    expect(connectionIdOf("sftp:3")).toBe(3);
    expect(connectionIdOf("smb:12")).toBe(12);
    expect(connectionIdOf("local")).toBeNull();
    expect(usesWindowsPaths("smb:12")).toBe(true);
    expect(usesWindowsPaths("sftp:3")).toBe(false);
  });
});

describe("parseS3Address", () => {
  it("knows the big services and leaves other addresses alone", () => {
    expect(parseS3Address(" https://s3.eu-central-1.amazonaws.com/bucket ")).toBe("https://s3.eu-central-1.amazonaws.com/bucket");
    expect(parseS3Address("abc.eu.r2.cloudflarestorage.com")).not.toBeNull();
    expect(parseS3Address("https://cloud.example.com/remote.php/dav/")).toBeNull();
    expect(parseS3Address("https://amazonaws.com.example.net/")).toBeNull();
    expect(sendsInTheClear({ protocol: "s3", host: "http://nas:9000" })).toBe(true);
    expect(sendsInTheClear({ protocol: "s3", host: "nas:9000" })).toBe(false);
  });
});
