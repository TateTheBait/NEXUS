import { beforeEach, describe, expect, it } from "vitest";
import { currentPath, useWorkspace } from "./workspace";

const s = () => useWorkspace.getState();

describe("workspace pane navigation", () => {
  beforeEach(() => useWorkspace.setState({ panes: {}, activePaneId: null }));

  it("tracks history with back/forward and truncates on new navigation", () => {
    s().ensurePane("p", "local", "C:\\");
    s().navigate("p", "C:\\Users");
    s().navigate("p", "C:\\Users\\me");
    expect(currentPath(s().panes.p)).toBe("C:\\Users\\me");
    s().back("p");
    s().back("p");
    expect(currentPath(s().panes.p)).toBe("C:\\");
    s().back("p"); // no-op at start
    expect(currentPath(s().panes.p)).toBe("C:\\");
    s().forward("p");
    expect(currentPath(s().panes.p)).toBe("C:\\Users");
    s().navigate("p", "D:\\");
    expect(s().panes.p!.history).toEqual(["C:\\", "C:\\Users", "D:\\"]);
    s().forward("p"); // nothing ahead
    expect(currentPath(s().panes.p)).toBe("D:\\");
  });

  it("clears selection on navigation and ignores duplicate navigation", () => {
    s().ensurePane("p", "local", "C:\\");
    s().setSelection("p", { selection: ["C:\\a"], anchor: "C:\\a", cursor: "C:\\a" });
    s().navigate("p", "C:\\");
    expect(s().panes.p!.selection).toEqual(["C:\\a"]);
    s().navigate("p", "C:\\b");
    expect(s().panes.p!.selection).toEqual([]);
  });

  it("back and forward return to the provider each entry was on", () => {
    s().ensurePane("p", "smb:1", "\\\\nas\\share");
    s().navigate("p", "C:\\data", "local");
    s().navigate("p", "/", "archive:3");
    s().back("p");
    expect([s().panes.p!.providerId, currentPath(s().panes.p)]).toEqual(["local", "C:\\data"]);
    s().back("p");
    expect([s().panes.p!.providerId, currentPath(s().panes.p)]).toEqual(["smb:1", "\\\\nas\\share"]);
    s().forward("p");
    s().forward("p");
    expect([s().panes.p!.providerId, currentPath(s().panes.p)]).toEqual(["archive:3", "/"]);
  });

  it("does not overwrite an existing pane", () => {
    s().ensurePane("p", "local", "C:\\");
    s().navigate("p", "C:\\x");
    s().ensurePane("p", "local", "E:\\");
    expect(currentPath(s().panes.p)).toBe("C:\\x");
  });
});
