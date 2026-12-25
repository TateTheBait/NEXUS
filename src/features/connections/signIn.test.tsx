// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ConnectOutcome } from "../../types/nexus";

const { signIn, cancel } = vi.hoisted(() => ({ signIn: vi.fn(), cancel: vi.fn(() => Promise.resolve()) }));
vi.mock("../../lib/ipc", () => ({ api: { connectionSignIn: signIn, connectionSignInCancel: cancel } }));
vi.mock("../../stores/ui", () => ({ toastError: vi.fn() }));
vi.mock("./connect", () => ({ connectAndOpen: vi.fn(), refreshConnections: vi.fn() }));
vi.mock("../queries", () => ({ useConnections: () => ({ data: [] }), useCloudServices: () => ({ data: [] }) }));

import { ConnectionDialogs } from "./ConnectionDialogs";
import { askBrowserSignIn } from "./store";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
let root: Root;
const button = (text: string) => [...document.querySelectorAll("button")].find((b) => b.textContent?.trim() === text)!;
const click = (text: string) => act(async () => button(text).click());

beforeEach(() => {
  vi.clearAllMocks();
  const el = document.body.appendChild(document.createElement("div"));
  root = createRoot(el);
  act(() => root.render(<ConnectionDialogs />));
});
afterEach(() => {
  act(() => root.unmount());
  document.body.innerHTML = "";
});

const ask = async () => {
  let answer!: Promise<unknown>;
  await act(async () => void (answer = askBrowserSignIn({ id: 4, name: "My files", protocol: "dropbox" }, false)));
  return { answer };
};

it("opens the browser only when asked, and can be tried again", async () => {
  const { answer } = await ask();
  expect(signIn).not.toHaveBeenCalled();
  expect(document.body.textContent).toContain("Dropbox's sign-in page");
  signIn.mockRejectedValueOnce({ kind: "timeout", message: "It took too long." });
  await click("Open sign-in page");
  expect(document.body.textContent).toContain("It took too long.");
  const done: ConnectOutcome = { status: "connected", providerId: "dropbox:4", home: "/", startPath: "/" };
  signIn.mockResolvedValueOnce(done);
  await click("Try again");
  expect(await answer).toEqual(done);
  expect(document.body.textContent).not.toContain("Sign in to");
});

it("tells the backend to stop waiting when cancelled", async () => {
  const { answer } = await ask();
  signIn.mockReturnValueOnce(new Promise(() => {}));
  await click("Open sign-in page");
  expect(document.body.textContent).toContain("Waiting for the browser");
  await click("Cancel");
  expect(await answer).toBeNull();
  expect(cancel).toHaveBeenCalledWith(4);
});
