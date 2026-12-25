import { expect, it } from "vitest";
import { inQueueOrder } from "./order";

it("lists running, then waiting in starting order, then finished transfers", () => {
  const ids = inQueueOrder([
    { id: 1, status: "completed", queuePlace: null },
    { id: 2, status: "running", queuePlace: null },
    { id: 3, status: "awaiting_conflict", queuePlace: null },
    { id: 4, status: "queued", queuePlace: 2 },
    { id: 5, status: "paused", queuePlace: 1 },
    { id: 6, status: "failed", queuePlace: null },
  ]).map((j) => j.id);
  expect(ids).toEqual([3, 2, 5, 4, 6, 1]);
});
