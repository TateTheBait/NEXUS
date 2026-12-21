import type { ChecksumAlgo } from "../../types/nexus";

export const ALGO_LABEL: Record<ChecksumAlgo, string> = { md5: "MD5", sha1: "SHA-1", sha256: "SHA-256", sha512: "SHA-512" };
const BY_LENGTH: Record<number, ChecksumAlgo> = { 32: "md5", 40: "sha1", 64: "sha256", 128: "sha512" };

/**
 * Find the checksum in what the user pasted: a bare hash, a `sha256sum` line
 * ("hash  name"), or a BSD line ("SHA256 (name) = hash"). Its length says which
 * kind it is. Returns null when there's no hash of a known length.
 */
export function parseExpected(input: string): { algo: ChecksumAlgo; hex: string } | null {
  const tokens = input.match(/[0-9a-fA-F]+/g) ?? [];
  // Longest first, so a SHA-512 isn't read as a shorter hash inside it.
  for (const t of tokens.sort((a, b) => b.length - a.length)) {
    const algo = BY_LENGTH[t.length];
    if (algo) return { algo, hex: t.toLowerCase() };
  }
  return null;
}

export type Comparison = { kind: "match"; algo: ChecksumAlgo } | { kind: "mismatch"; algo: ChecksumAlgo } | { kind: "missing"; algo: ChecksumAlgo } | { kind: "unrecognized" };

/** Compare a pasted value with the computed sums. */
export function compareExpected(input: string, sums: { algo: ChecksumAlgo; hex: string }[]): Comparison | null {
  if (!input.trim()) return null;
  const want = parseExpected(input);
  if (!want) return { kind: "unrecognized" };
  const have = sums.find((s) => s.algo === want.algo);
  if (!have) return { kind: "missing", algo: want.algo };
  return { kind: have.hex === want.hex ? "match" : "mismatch", algo: want.algo };
}
