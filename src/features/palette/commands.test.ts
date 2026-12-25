import { describe, expect, it } from "vitest";
import { commandsOf, matchCommands, offerCommands, paneCommands, type Command } from "./commands";

const c = (label: string, disabled: string | false = false, group = "This folder"): Command => ({ label, group, disabled, onSelect: () => {} });
const labels = (all: Command[], q: string) => matchCommands(all, q).map((x) => x.label);

describe("command palette", () => {
  const all = [c("Open in new tab"), c("New folder"), c("Rename"), c("Copy to other pane"), c("Settings", false, "NEXUS"), c("Paste", "Nothing to paste.")];

  it("shows everything at first, what can't be done now last", () => {
    expect(labels(all, " ")).toEqual(["Open in new tab", "New folder", "Rename", "Copy to other pane", "Settings", "Paste"]);
    expect(labels([c("Paste", "x"), c("Rename")], "")).toEqual(["Rename", "Paste"]);
  });

  it("finds words in any order, best match first", () => {
    expect(labels(all, "new")).toEqual(["New folder", "Open in new tab"]);
    expect(labels(all, "pane copy")).toEqual(["Copy to other pane"]);
    expect(labels(all, "nexus")).toEqual(["Settings"]);
    expect(labels(all, "zzz")).toEqual([]);
    expect(labels([c("Go to Résumés (2)")], "resumes (2")).toEqual(["Go to Résumés (2)"]);
  });

  it("asks the pane, as long as it is there", () => {
    const stop = offerCommands("p", () => commandsOf("Pane", [{ label: "Up", onSelect: () => {} }, "sep"]));
    expect(paneCommands("p").map((x) => [x.group, x.label])).toEqual([["Pane", "Up"]]);
    stop();
    expect(paneCommands("p")).toEqual([]);
    expect(paneCommands(null)).toEqual([]);
  });
});
