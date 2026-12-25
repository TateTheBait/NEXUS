import { isFinished, type TransferJob } from "../../types/nexus";

type Job = Pick<TransferJob, "id" | "status" | "queuePlace">;

/** What is running first, then what waits in the order it will start, then what is finished; newest first. */
export function inQueueOrder<T extends Job>(jobs: T[]): T[] {
  const group = (j: Job) => (isFinished(j.status) ? 2 : j.queuePlace != null ? 1 : 0);
  return [...jobs].sort((a, b) => group(a) - group(b) || (a.queuePlace ?? 0) - (b.queuePlace ?? 0) || b.id - a.id);
}
