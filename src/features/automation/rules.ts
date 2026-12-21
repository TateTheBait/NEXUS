import type { AutomationRule } from "../../types/nexus";

export const INTERVALS: { value: number; label: string }[] = [
  { value: 0, label: "Only when I click Run" },
  { value: 5, label: "Every 5 minutes" },
  { value: 15, label: "Every 15 minutes" },
  { value: 30, label: "Every 30 minutes" },
  { value: 60, label: "Every hour" },
  { value: 360, label: "Every 6 hours" },
  { value: 1440, label: "Every day" },
];

export function newRule(source?: { providerId: string; path: string }): AutomationRule {
  return {
    id: 0,
    name: "",
    enabled: true,
    sourceProvider: source?.providerId ?? "local",
    sourcePath: source?.path ?? "",
    pattern: "",
    matchCase: false,
    minAgeMinutes: 5,
    action: "move",
    destProvider: "local",
    destPath: "",
    conflict: "skip",
    intervalMinutes: 0,
  };
}

/** A one-line description of what a rule does, for the list. */
export function describeRule(r: AutomationRule, place: (providerId: string, path: string) => string): string {
  const when = INTERVALS.find((i) => i.value === r.intervalMinutes)?.label.toLowerCase() ?? `every ${r.intervalMinutes} minutes`;
  if (r.action === "sync") return `Sync ${place(r.sourceProvider, r.sourcePath)} → ${place(r.destProvider, r.destPath)}${r.conflict === "replace_older" ? ", replacing older copies" : ""}, ${when}`;
  return `${r.action === "move" ? "Move" : "Copy"} “${r.pattern}” from ${place(r.sourceProvider, r.sourcePath)} to ${place(r.destProvider, r.destPath)}, ${when}`;
}

/** Checks the form can show before asking the backend (which checks again). */
/** Switching action keeps the conflict choice valid for it. */
export function withAction(r: AutomationRule, action: AutomationRule["action"]): AutomationRule {
  const conflict = action === "sync" ? (r.conflict === "keep_both" ? "skip" : r.conflict) : r.conflict === "replace_older" ? "skip" : r.conflict;
  return { ...r, action, conflict };
}

export function ruleProblem(r: AutomationRule): string | null {
  if (!r.name.trim()) return "Give the rule a name.";
  if (r.action !== "sync" && !r.pattern.trim()) return "Say which files: e.g. *.pdf, or a word in their names.";
  if (!r.sourcePath.trim()) return "Choose the folder to take files from.";
  if (!r.destPath.trim()) return "Choose the folder to put files in.";
  if (r.sourceProvider === r.destProvider && r.sourcePath.replace(/[\\/]+$/, "").toLowerCase() === r.destPath.replace(/[\\/]+$/, "").toLowerCase()) return "The source and destination are the same folder.";
  if (!Number.isFinite(r.minAgeMinutes) || r.minAgeMinutes < 0 || r.minAgeMinutes > 10080) return "Wait between 0 minutes and 7 days.";
  return null;
}
