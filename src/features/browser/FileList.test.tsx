import { cleanup, fireEvent, render } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useState } from "react";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Selection } from "../../stores/workspace";
import type { Entry } from "../../types/nexus";
import { FileList } from "./FileList";
import { UP } from "./selection";

beforeAll(() => {
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
  Element.prototype.scrollTo = () => {};
});
afterEach(cleanup);

const entry = (name: string): Entry => ({ name, path: `C:\\f\\${name}`, kind: "file", linkTargetKind: null, size: 1, modified: null, created: null, extension: null, hidden: false, system: false, readonly: false, onlineOnly: false }) as Entry;

function setup(names: string[], top = false) {
  const go = vi.fn();
  const onOpen = vi.fn();
  const onPreview = vi.fn();
  let sel: Selection = { selection: [], anchor: null, cursor: null };
  const entries = names.map(entry);
  function Host() {
    const [s, setS] = useState(sel);
    sel = s;
    return (
      <FileList providerId="local" view="details" label="Files in f" entries={entries} up={top ? null : { name: "C:", target: "C:\\", go }} emptyNote="Nothing here" sel={s} sort={{ key: "name", dir: "asc" }} rowHeight={26}
        onSort={() => {}} onSelect={setS} onOpen={onOpen} onPreview={onPreview} onKeyDown={() => false} focusSignal={0} onDragStartEntries={() => []} onDropInto={() => {}} canDropInto={() => true} onDropFiles={() => {}} />
    );
  }
  const r = render(<QueryClientProvider client={new QueryClient()}><Host /></QueryClientProvider>);
  const press = (key: string, mods = {}) => fireEvent.keyDown(r.getByRole("grid"), { key, ...mods });
  return { ...r, go, onOpen, onPreview, press, sel: () => sel, text: () => r.container.textContent };
}

describe('the ".." row', () => {
  it("opens the folder above and is one step above the first item", () => {
    const t = setup(["a", "b"]);
    t.press("ArrowDown");
    expect(t.sel().selection).toEqual(["C:\\f\\a"]);
    t.press("ArrowUp");
    expect(t.sel()).toMatchObject({ selection: [], cursor: UP });
    t.press(" ");
    expect(t.onPreview).not.toHaveBeenCalled();
    t.press("Enter");
    expect(t.go).toHaveBeenCalledOnce();
    expect(t.onOpen).not.toHaveBeenCalled();
  });

  it("is never selected, so nothing can be done to the folder above", () => {
    const t = setup(["a", "b"]);
    const both = ["C:\\f\\a", "C:\\f\\b"];
    t.press("a", { ctrlKey: true });
    expect(t.sel().selection).toEqual(both);
    t.press("End");
    t.press("Home", { shiftKey: true });
    expect(t.sel().selection).toEqual(both);
    t.press("Home");
    expect(t.sel().selection).toEqual([]);
    t.press("End", { shiftKey: true });
    expect(t.sel().selection).toEqual(both);
  });

  it("is there in an empty folder, and not at the top", () => {
    const t = setup([]);
    expect(t.text()).toContain("Nothing here");
    t.press("ArrowDown");
    t.press("Enter");
    expect(t.go).toHaveBeenCalledOnce();
    cleanup();
    const top = setup(["a"], true);
    top.press("Home");
    expect(top.sel().selection).toEqual(["C:\\f\\a"]);
    top.press("Enter");
    expect(top.onOpen).toHaveBeenCalledOnce();
  });

  it("isn't found by typing a dot", () => {
    const t = setup([".git", "a"]);
    t.press(".");
    expect(t.sel().selection).toEqual(["C:\\f\\.git"]);
  });
});

describe("without a mouse", () => {
  const box = { clientHeight: 400, clientWidth: 800 };
  const saved = Object.keys(box).map((k) => [k, Object.getOwnPropertyDescriptor(Element.prototype, k)!] as const);
  // The list draws only what fits, and nothing has a size here.
  beforeAll(() => Object.entries(box).forEach(([k, v]) => Object.defineProperty(Element.prototype, k, { configurable: true, value: v })));
  afterAll(() => saved.forEach(([k, d]) => Object.defineProperty(Element.prototype, k, d)));

  it("tells screen readers which item the keyboard is on", () => {
    const t = setup(["a", "b"]);
    const grid = t.getByRole("grid", { name: "Files in f" });
    expect(grid.getAttribute("aria-activedescendant")).toBeNull();
    t.press("ArrowDown");
    t.press("ArrowDown");
    const at = document.getElementById(grid.getAttribute("aria-activedescendant")!)!;
    expect(at.textContent).toContain("b");
    expect(at.getAttribute("aria-selected")).toBe("true");
  });

  it("the Menu key means the item it is on, and keeps the selection", async () => {
    const t = setup(["a", "b", "c"]);
    t.press("ArrowDown");
    t.press("ArrowDown", { shiftKey: true });
    const seen: string[] = [];
    const see = (e: Event) => seen.push((e.target as HTMLElement).textContent ?? "");
    document.body.addEventListener("contextmenu", see);
    fireEvent.contextMenu(t.getByRole("grid"), { button: 0 });
    await new Promise((r) => requestAnimationFrame(r));
    document.body.removeEventListener("contextmenu", see);
    expect(seen).toHaveLength(1);
    expect(seen[0]).toContain("b");
    expect(t.sel().selection).toEqual(["C:\\f\\a", "C:\\f\\b"]);
    // With the mouse, the empty part of the list is the folder itself.
    fireEvent.contextMenu(t.getByRole("grid"), { button: 2 });
    expect(t.sel().selection).toEqual([]);
  });
});
