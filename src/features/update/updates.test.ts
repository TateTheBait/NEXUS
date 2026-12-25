import { beforeEach, expect, it, vi } from "vitest";
import { useUi } from "../../stores/ui";

const updateCheck = vi.fn();
vi.mock("../../lib/ipc", () => ({ api: { updateCheck: () => updateCheck() } }));
const { checkQuietly, isDue, readLast } = await import("./updates");

const DAY = 24 * 3600 * 1000;
beforeEach(() => {
  localStorage.clear();
  updateCheck.mockReset();
  useUi.setState({ toasts: [] });
});
const titles = () => useUi.getState().toasts.map((t) => t.title);

it("asks once a day and announces a version once", async () => {
  updateCheck.mockResolvedValue({ current: "0.4.0", newer: "0.5.0" });
  await checkQuietly(10 * DAY);
  await checkQuietly(10 * DAY + 1000);
  expect(updateCheck).toHaveBeenCalledOnce();
  await checkQuietly(11 * DAY);
  expect(updateCheck).toHaveBeenCalledTimes(2);
  expect(titles()).toEqual(["NEXUS 0.5.0 is available"]);
});

it("is quiet when it fails, and waits a day", async () => {
  updateCheck.mockRejectedValue({ message: "no network" });
  await checkQuietly(10 * DAY);
  expect(titles()).toEqual([]);
  expect(isDue(readLast(), 10 * DAY + 5)).toBe(false);
});

it("survives a clock that was wrong, and damaged data", () => {
  expect(isDue({ at: 50 * DAY, told: null }, 10 * DAY)).toBe(true);
  localStorage.setItem("nexus.updates.v1", "{oops");
  expect(readLast()).toEqual({ at: 0, told: null });
});
