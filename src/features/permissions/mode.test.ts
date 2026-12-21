import { describe, expect, it } from "vitest";
import { bit, modeString, octal, parseOctal } from "./mode";

describe("unix modes", () => {
  it("formats like ls -l", () => {
    expect(modeString(0o755)).toBe("rwxr-xr-x");
    expect(modeString(0o640)).toBe("rw-r-----");
    expect(modeString(0o4755)).toBe("rwsr-xr-x");
    expect(modeString(0o1777)).toBe("rwxrwxrwt");
    expect(modeString(0o2644)).toBe("rw-r-Sr--");
  });
  it("converts octal both ways", () => {
    expect(octal(0o644)).toBe("644");
    expect(octal(0o4755)).toBe("4755");
    expect(parseOctal("0755")).toBe(0o755);
    expect(parseOctal("644")).toBe(0o644);
    expect(parseOctal("8")).toBeNull();
    expect(parseOctal("12345")).toBeNull();
  });
  it("maps the grid to bits", () => {
    expect(bit(0, 0)).toBe(0o400);
    expect(bit(1, 1)).toBe(0o020);
    expect(bit(2, 2)).toBe(0o001);
  });
});
