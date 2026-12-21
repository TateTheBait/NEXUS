import { describe, expect, it } from "vitest";
import { compareExpected, parseExpected } from "./compare";

const sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const md5 = "900150983cd24fb0d6963f7d28e17f72";
const sums = [
  { algo: "sha256" as const, hex: sha256 },
  { algo: "md5" as const, hex: md5 },
];

describe("checksum comparison", () => {
  it("reads bare, sha256sum and BSD formats, any case", () => {
    expect(parseExpected(sha256.toUpperCase())).toEqual({ algo: "sha256", hex: sha256 });
    expect(parseExpected(`${sha256}  setup.exe`)).toEqual({ algo: "sha256", hex: sha256 });
    expect(parseExpected(`SHA256 (setup.exe) = ${sha256}`)).toEqual({ algo: "sha256", hex: sha256 });
    expect(parseExpected(`  ${md5}\n`)).toEqual({ algo: "md5", hex: md5 });
    expect(parseExpected("not a hash")).toBeNull();
  });

  it("matches, mismatches and says when the kind wasn't calculated", () => {
    expect(compareExpected(sha256, sums)).toEqual({ kind: "match", algo: "sha256" });
    expect(compareExpected(sha256.replace(/^b/, "c"), sums)).toEqual({ kind: "mismatch", algo: "sha256" });
    expect(compareExpected("a9993e364706816aba3e25717850c26c9cd0d89d", sums)).toEqual({ kind: "missing", algo: "sha1" });
    expect(compareExpected("xyz", sums)).toEqual({ kind: "unrecognized" });
    expect(compareExpected("  ", sums)).toBeNull();
  });
});
