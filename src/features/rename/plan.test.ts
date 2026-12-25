import { describe, expect, it } from "vitest";
import type { Entry } from "../../types/nexus";
import { DEFAULTS, planRename, splitName, type RenameOptions } from "./plan";

const entry = (name: string, kind = "file", modified: number | null = new Date(2026, 2, 5, 12).getTime()) => ({ name, path: `C:\\${name}`, kind, modified }) as Entry;
const plan = (names: string[], o: Partial<RenameOptions>, others: string[] = [], sameCase = false) => planRename(names.map((n) => entry(n)), { ...DEFAULTS, ...o }, others, sameCase);
const to = (names: string[], o: Partial<RenameOptions>) => plan(names, o).rows.map((r) => r.to);

describe("renaming many items", () => {
  it("leaves the ending alone unless asked", () => {
    expect(splitName(entry("a.tar.gz"))).toEqual(["a.tar", ".gz"]);
    expect(splitName(entry(".env"))).toEqual([".env", ""]);
    expect(splitName(entry("v1.2", "directory"))).toEqual(["v1.2", ""]);
    expect(to(["txt notes.txt"], { find: "txt", replace: "my" })).toEqual(["my notes.txt"]);
    expect(to(["a.JPEG"], { find: ".jpeg", replace: ".jpg", ending: true })).toEqual(["a.jpg"]);
    expect(to(["A.JPG"], { letters: "lower" })).toEqual(["a.JPG"]);
    expect(to(["A.JPG"], { letters: "lower", ending: true })).toEqual(["a.jpg"]);
  });

  it("replaces plain text literally, and regular expressions with groups", () => {
    expect(to(["a (1).txt", "a+b.txt"], { find: "(1)", replace: "$1" })).toEqual(["a $1.txt", "a+b.txt"]);
    expect(to(["IMG_12"], { find: "img", replace: "Pic" })).toEqual(["Pic_12"]);
    expect(to(["IMG_12"], { find: "img", replace: "Pic", matchCase: true })).toEqual(["IMG_12"]);
    expect(to(["2024 trip"], { find: "(\\d+) (\\w+)", replace: "$2 $1", regex: true })).toEqual(["trip 2024"]);
    expect(plan(["a"], { find: "(", regex: true }).error).toBeTruthy();
  });

  it("numbers, dates and changes letters", () => {
    expect(to(["b.jpg", "a.jpg"], { pattern: "Trip {n}", start: 9, digits: 3 })).toEqual(["Trip 009.jpg", "Trip 010.jpg"]);
    expect(to(["a.txt"], { pattern: "{date} {name}" })).toEqual(["2026-03-05 a.txt"]);
    expect(to(["DON'T look éric.txt"], { letters: "title" })).toEqual(["Don't Look Éric.txt"]);
    expect(planRename([entry("a", "file", null)], { ...DEFAULTS, pattern: "{date}" }, [], false).rows[0]!.problem).toBeTruthy();
  });

  it("finds names that can't be used", () => {
    const problems = (...a: Parameters<typeof plan>) => plan(...a).rows.map((r) => !!r.problem);
    expect(problems(["a", "b"], { pattern: "same" })).toEqual([true, true]);
    expect(problems(["a", "b"], { find: "a", replace: "C" }, ["c"])).toEqual([true, false]);
    expect(problems(["a", "b"], { find: "a", replace: "C" }, ["c"], true)).toEqual([false, false]);
    // One that stays has the name another would get.
    expect(problems(["a", "b"], { find: "a", replace: "b" })).toEqual([true, true]);
    expect(problems(["a"], { pattern: "{name}?" })).toEqual([true]);
    expect(problems(["a"], { pattern: "" })).toEqual([true]);
    // Taking over the present names of others in the list is fine.
    expect(problems(["1", "2", "3"], { pattern: "{n}", start: 2 })).toEqual([false, false, false]);
  });
});
