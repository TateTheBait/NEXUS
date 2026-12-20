import { describe, expect, it } from "vitest";
import { hostKeyFileFor, parseQuickAddress } from "./help";

describe("parseQuickAddress", () => {
  it("reads user, host, port and path", () => {
    expect(parseQuickAddress("me@files.example.com")).toEqual({ host: "files.example.com", port: undefined, username: "me", startPath: undefined });
    expect(parseQuickAddress("sftp://me@10.0.0.5:2222/var/www")).toEqual({ host: "10.0.0.5", port: 2222, username: "me", startPath: "/var/www" });
    expect(parseQuickAddress("nas.local:22")).toEqual({ host: "nas.local", port: 22, username: undefined, startPath: undefined });
    expect(parseQuickAddress("me@[fe80::1]:22")).toEqual({ host: "fe80::1", port: 22, username: "me", startPath: undefined });
  });
  it("rejects junk", () => {
    expect(parseQuickAddress("")).toBeNull();
    expect(parseQuickAddress("two words")).toBeNull();
    expect(parseQuickAddress("host:70000")).toBeNull();
  });
});

describe("hostKeyFileFor", () => {
  it("names the usual OpenSSH host key file", () => {
    expect(hostKeyFileFor("ssh-ed25519")).toBe("/etc/ssh/ssh_host_ed25519_key.pub");
    expect(hostKeyFileFor("ecdsa-sha2-nistp256")).toBe("/etc/ssh/ssh_host_ecdsa_key.pub");
    expect(hostKeyFileFor("rsa-sha2-512")).toBe("/etc/ssh/ssh_host_rsa_key.pub");
  });
});
