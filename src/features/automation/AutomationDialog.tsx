import { useQuery, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { Play, Plus, Trash2, Workflow } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { create } from "zustand";
import { btn, DialogFrame } from "../../components/DialogHost";
import { formatBytes, formatDate } from "../../lib/format";
import { api } from "../../lib/ipc";
import { confirmDialog, toast, toastError } from "../../stores/ui";
import { currentPath, useWorkspace } from "../../stores/workspace";
import type {
  AutomationPlan,
  AutomationRule,
  NexusError,
} from "../../types/nexus";
import { useConnections } from "../queries";
import { describeRule, INTERVALS, newRule, ruleProblem, withAction } from "./rules";

export const useAutomationDialog = create<{
  open: boolean;
  setOpen: (o: boolean) => void;
}>((set) => ({ open: false, setOpen: (open) => set({ open }) }));
export const openAutomation = () =>
  useAutomationDialog.getState().setOpen(true);

const RULES = ["automationRules"];
const field =
  "h-7 rounded-[3px] border border-line-strong bg-bg-0 px-2 text-fg-1 outline-none focus:border-accent";
const input = `${field} w-full`;

/** Rules that ran in the background refresh the list. */
export function startAutomationSync(onRan: () => void) {
  return listen("automation://ran", onRan);
}

function usePlaces() {
  const { data: connections = [] } = useConnections();
  const panes = useWorkspace((s) => s.panes);
  const providers = useMemo(
    () => [
      { id: "local", label: "This PC" },
      ...connections.map((c) => ({
        id: c.providerId,
        label: `${c.name}${c.connected ? "" : " (not connected)"}`,
      })),
    ],
    [connections],
  );
  const label = (id: string) =>
    providers.find((p) => p.id === id)?.label.replace(" (not connected)", "") ??
    id;
  // Folders open in tabs, to pick from instead of typing.
  const open = useMemo(() => {
    const seen = new Set<string>();
    return Object.values(panes)
      .map((p) => ({ providerId: p.providerId, path: currentPath(p) ?? "" }))
      .filter(
        (p) =>
          p.path &&
          !p.providerId.startsWith("archive:") &&
          !seen.has(`${p.providerId}|${p.path}`) &&
          seen.add(`${p.providerId}|${p.path}`),
      );
  }, [panes]);
  const place = (providerId: string, path: string) =>
    providerId === "local" ? path : `${label(providerId)}:${path}`;
  return { providers, open, place };
}

function FolderField({
  label,
  providerId,
  path,
  onChange,
}: {
  label: string;
  providerId: string;
  path: string;
  onChange: (providerId: string, path: string) => void;
}) {
  const { providers, open, place } = usePlaces();
  return (
    <fieldset className="mb-2">
      <legend className="mb-1 text-fg-2">{label}</legend>
      <div className="flex gap-1.5">
        <select
          aria-label={`${label}: where`}
          className={`${field} w-40 shrink-0`}
          value={providerId}
          onChange={(e) => onChange(e.target.value, path)}
        >
          {providers.map((p) => (
            <option key={p.id} value={p.id}>
              {p.label}
            </option>
          ))}
          {!providers.some((p) => p.id === providerId) && (
            <option value={providerId}>{providerId}</option>
          )}
        </select>
        <input
          aria-label={`${label}: folder`}
          className={`${input} font-mono text-[11.5px]`}
          value={path}
          spellCheck={false}
          placeholder={
            providerId === "local" ? "C:\\Users\\you\\Downloads" : "/folder"
          }
          onChange={(e) => onChange(providerId, e.target.value)}
        />
      </div>
      {open.length > 0 && (
        <select
          aria-label={`${label}: pick an open folder`}
          className="mt-1 w-full rounded-[3px] border border-line bg-bg-1 px-1.5 py-0.5 text-[11.5px] text-fg-2"
          value=""
          onChange={(e) => {
            const p = open[Number(e.target.value)];
            if (p) onChange(p.providerId, p.path);
          }}
        >
          <option value="">Use a folder open in a tab…</option>
          {open.map((p, i) => (
            <option key={`${p.providerId}|${p.path}`} value={i}>
              {place(p.providerId, p.path)}
            </option>
          ))}
        </select>
      )}
    </fieldset>
  );
}

function Editor({
  initial,
  onSaved,
  onDeleted,
}: {
  initial: AutomationRule;
  onSaved: (r: AutomationRule) => void;
  onDeleted: () => void;
}) {
  const [r, setR] = useState(initial);
  const [plan, setPlan] = useState<AutomationPlan | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    setR(initial);
    setPlan(null);
    setError(null);
  }, [initial]);
  const set = <K extends keyof AutomationRule>(k: K, v: AutomationRule[K]) => {
    setR((x) => ({ ...x, [k]: v }));
    setPlan(null);
  };
  const problem = ruleProblem(r);
  const dirty =
    JSON.stringify({ ...r, lastRun: 0, lastResult: 0 }) !==
    JSON.stringify({ ...initial, lastRun: 0, lastResult: 0 });

  const act = async (what: "preview" | "save" | "run") => {
    if (problem) {
      setError(problem);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      if (what === "preview") setPlan(await api.automationPreview(r));
      else {
        const saved = await api.automationSave(r);
        if (what === "run") {
          const res = await api.automationRun(saved.id);
          toast({
            tone: res.jobId ? "success" : "info",
            title: r.name,
            body: res.message,
          });
        } else
          toast({
            tone: "success",
            title: "Rule saved",
            body: r.intervalMinutes
              ? "It runs on its schedule while NEXUS is open."
              : "Run it with Run now.",
          });
        onSaved(saved);
      }
    } catch (e) {
      setError((e as NexusError).message ?? String(e));
    } finally {
      setBusy(false);
    }
  };

  const remove = async () => {
    if (
      !(await confirmDialog({
        title: `Delete the rule "${initial.name}"?`,
        body: "Only the rule is deleted; no files are affected.",
        confirmLabel: "Delete rule",
      }))
    )
      return;
    try {
      await api.automationDelete(initial.id);
      onDeleted();
    } catch (e) {
      toastError(e, "Couldn't delete the rule");
    }
  };

  return (
    <form
      className="flex min-w-0 flex-1 flex-col"
      onSubmit={(e) => {
        e.preventDefault();
        act("save");
      }}
    >
      <div className="min-h-0 flex-1 overflow-y-auto pr-1">
        <label className="mb-1 block text-fg-2" htmlFor="rule-name">
          Name
        </label>
        <input
          id="rule-name"
          className={`${input} mb-2`}
          value={r.name}
          maxLength={80}
          placeholder="e.g. Put downloaded PDFs in Documents"
          onChange={(e) => set("name", e.target.value)}
        />
        <FolderField
          label="Take files from"
          providerId={r.sourceProvider}
          path={r.sourcePath}
          onChange={(p, path) =>
            setR((x) => ({ ...x, sourceProvider: p, sourcePath: path }))
          }
        />
        {r.action !== "sync" && (
        <div className="mb-2 flex items-end gap-2">
          <div className="flex-1">
            <label className="mb-1 block text-fg-2" htmlFor="rule-pattern">
              Whose names match
            </label>
            <input
              id="rule-pattern"
              className={`${input} font-mono text-[11.5px]`}
              value={r.pattern}
              spellCheck={false}
              placeholder="*.pdf, invoice*, or words"
              onChange={(e) => set("pattern", e.target.value)}
            />
          </div>
          <label className="mb-1.5 flex items-center gap-1 text-fg-2">
            <input
              type="checkbox"
              className="accent-[var(--accent)]"
              checked={r.matchCase}
              onChange={(e) => set("matchCase", e.target.checked)}
            />
            Match case
          </label>
        </div>
        )}
        <div className="mb-2 flex items-center gap-2 text-fg-2">
          <label htmlFor="rule-age">Leave files changed in the last</label>
          <input
            id="rule-age"
            type="number"
            min={0}
            max={10080}
            className={`${field} w-16`}
            value={r.minAgeMinutes}
            onChange={(e) =>
              set(
                "minAgeMinutes",
                Math.max(0, Math.round(Number(e.target.value) || 0)),
              )
            }
          />
          <span>minutes (they may still be downloading)</span>
        </div>
        <div
          className="mb-2 flex items-center gap-3 text-fg-2"
          role="radiogroup"
          aria-label="Action"
        >
          {(["move", "copy", "sync"] as const).map((a) => (
            <label
              key={a}
              className="flex items-center gap-1"
              title={a === "sync" ? "Copy what is new in the folder (at every depth) to the other folder. Nothing is ever deleted." : undefined}
            >
              <input
                type="radio"
                name="rule-action"
                className="accent-[var(--accent)]"
                checked={r.action === a}
                onChange={() => {
                  setR((x) => withAction(x, a));
                  setPlan(null);
                }}
              />
              {a === "move" ? "Move them" : a === "copy" ? "Copy them" : "Sync the whole folder"}
            </label>
          ))}
        </div>
        <FolderField
          label="Into"
          providerId={r.destProvider}
          path={r.destPath}
          onChange={(p, path) =>
            setR((x) => ({ ...x, destProvider: p, destPath: path }))
          }
        />
        <div
          className="mb-2 flex items-center gap-3 text-fg-2"
          role="radiogroup"
          aria-label="If a file of the same name is already there"
        >
          <span>{r.action === "sync" ? "When a file changed:" : "If the name is taken:"}</span>
          {(r.action === "sync" ? (["skip", "replace_older"] as const) : (["skip", "keep_both"] as const)).map((c) => (
            <label key={c} className="flex items-center gap-1">
              <input
                type="radio"
                name="rule-conflict"
                className="accent-[var(--accent)]"
                checked={r.conflict === c}
                onChange={() => set("conflict", c)}
              />
              {r.action === "sync"
                ? c === "skip"
                  ? "Copy only new files"
                  : "Replace older copies with newer ones"
                : c === "skip"
                  ? "Leave the file where it is"
                  : "Keep both (numbered name)"}
            </label>
          ))}
        </div>
        <div className="mb-2 flex items-center gap-2 text-fg-2">
          <label htmlFor="rule-when">Run</label>
          <select
            id="rule-when"
            className={`${field} w-52`}
            value={r.intervalMinutes}
            onChange={(e) => set("intervalMinutes", Number(e.target.value))}
          >
            {INTERVALS.map((i) => (
              <option key={i.value} value={i.value}>
                {i.label}
              </option>
            ))}
          </select>
          <label className="ml-2 flex items-center gap-1">
            <input
              type="checkbox"
              className="accent-[var(--accent)]"
              checked={r.enabled}
              onChange={(e) => set("enabled", e.target.checked)}
            />
            On
          </label>
        </div>
        <p className="mb-2 text-[11.5px] text-fg-3">
          Only files directly in the folder are taken (not subfolders or links);
          unfinished downloads and Office lock files are ignored. Moves go
          through the transfer queue: the original is removed only after the
          copy is verified. Scheduled rules run while NEXUS is open.
        </p>
        {(error || problem) && (
          <p
            role="alert"
            className={`mb-2 ${error ? "text-danger" : "text-fg-3"}`}
          >
            {error ?? problem}
          </p>
        )}
        {plan && (
          <div
            className="mb-2 rounded-[3px] border border-line bg-bg-1 p-2"
            aria-live="polite"
          >
            <p className="text-fg-1">
              {plan.files.length === 0
                ? r.action === "sync"
                  ? "Already in sync: nothing to copy right now."
                  : "No files would be taken right now."
                : `${plan.files.length.toLocaleString()} ${r.action === "sync" ? "item" : "file"}${plan.files.length === 1 ? "" : "s"} would be ${r.action === "move" ? "moved" : "copied"} now${plan.replaces ? ` (${plan.replaces} replacing older copies)` : ""}${plan.truncated ? " (more on later runs)" : ""}:`}
            </p>
            {plan.files.length > 0 && (
              <ul className="mt-1 max-h-28 overflow-y-auto font-mono text-[11px] text-fg-2">
                {plan.files.slice(0, 50).map((f) => (
                  <li key={f.path} className="flex justify-between gap-2">
                    <span className="truncate">{f.name}</span>
                    <span className="shrink-0 text-fg-3">
                      {formatBytes(f.size)}
                    </span>
                  </li>
                ))}
                {plan.files.length > 50 && (
                  <li className="text-fg-3">
                    …and {plan.files.length - 50} more
                  </li>
                )}
              </ul>
            )}
            {!!plan.conflicts && (
              <p className="mt-1 text-[11.5px] text-warning">
                {plan.conflicts} file{plan.conflicts === 1 ? " differs" : "s differ"} but won't be replaced
                {r.conflict === "replace_older" ? " (newer or the same age in the destination)" : ""}. Compare the folders to look at them.
              </p>
            )}
            {(plan.tooRecent > 0 || plan.partial > 0) && (
              <p className="mt-1 text-[11.5px] text-fg-3">
                {plan.tooRecent > 0 &&
                  `${plan.tooRecent} changed too recently (left for a later run). `}
                {plan.partial > 0 &&
                  `${plan.partial} unfinished download or lock file ignored.`}
              </p>
            )}
          </div>
        )}
      </div>
      <div className="flex items-center gap-2 border-t border-line pt-2">
        {initial.id !== 0 && (
          <button
            type="button"
            className={`${btn.secondary} flex items-center gap-1`}
            onClick={remove}
          >
            <Trash2 size={12} /> Delete
          </button>
        )}
        <span className="flex-1" />
        <button
          type="button"
          className={btn.secondary}
          disabled={busy || !!problem}
          onClick={() => act("preview")}
        >
          Preview
        </button>
        <button
          type="button"
          className={`${btn.secondary} flex items-center gap-1`}
          disabled={busy || !!problem}
          onClick={() => act("run")}
          title="Save, then run once now"
        >
          <Play size={11} /> Run now
        </button>
        <button
          type="submit"
          className={btn.primary}
          disabled={busy || !!problem || (!dirty && initial.id !== 0)}
        >
          Save
        </button>
      </div>
    </form>
  );
}

/** Folder rules: list on the left, the selected rule's form on the right. */
export function AutomationDialog() {
  const { open, setOpen } = useAutomationDialog();
  const qc = useQueryClient();
  const rules = useQuery({
    queryKey: RULES,
    queryFn: api.automationList,
    enabled: open,
  });
  const [selected, setSelected] = useState<AutomationRule | null>(null);
  const { place } = usePlaces();
  // Select plain values: a selector returning a new object would re-render forever.
  const activePane = useWorkspace((s) =>
    s.activePaneId ? s.panes[s.activePaneId] : undefined,
  );
  const activeSource =
    activePane && !activePane.providerId.startsWith("archive:")
      ? {
          providerId: activePane.providerId,
          path: currentPath(activePane) ?? "",
        }
      : undefined;
  useEffect(() => {
    if (!open) return;
    const un = startAutomationSync(() =>
      qc.invalidateQueries({ queryKey: RULES }),
    );
    return () => void un.then((f) => f());
  }, [open, qc]);
  useEffect(() => {
    if (open && rules.data && !selected)
      setSelected(rules.data[0] ?? newRule(activeSource));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, rules.data]);
  if (!open) return null;
  const close = () => {
    setOpen(false);
    setSelected(null);
  };
  const refresh = () => qc.invalidateQueries({ queryKey: RULES });

  return (
    <DialogFrame title="Automation" onClose={close} width={860}>
      <div className="flex h-[min(480px,62vh)] gap-4">
        <div className="flex w-60 shrink-0 flex-col border-r border-line pr-3">
          <button
            type="button"
            className={`${btn.secondary} mb-2 flex items-center justify-center gap-1`}
            onClick={() => setSelected(newRule(activeSource))}
          >
            <Plus size={12} /> New rule
          </button>
          {rules.isError && (
            <p className="text-danger">
              {(rules.error as unknown as NexusError).message}
            </p>
          )}
          {rules.data?.length === 0 && (
            <p className="text-[11.5px] text-fg-3">
              No rules yet. A rule moves or copies files whose names match, from
              one folder to another, by hand or on a schedule.
            </p>
          )}
          <ul className="flex-1 overflow-y-auto" aria-label="Rules">
            {rules.data?.map((r) => (
              <li key={r.id}>
                <button
                  type="button"
                  aria-current={selected?.id === r.id ? "true" : undefined}
                  onClick={() => setSelected(r)}
                  className={`mb-0.5 w-full rounded-[3px] px-2 py-1.5 text-left ${selected?.id === r.id ? "bg-accent-soft" : "hover:bg-bg-3"}`}
                  title={describeRule(r, place)}
                >
                  <span className="flex items-center gap-1.5">
                    <Workflow
                      size={12}
                      className={r.enabled ? "text-accent" : "text-fg-3"}
                      aria-hidden
                    />
                    <span className="truncate text-fg-1">{r.name}</span>
                    {!r.enabled && (
                      <span className="text-[10.5px] text-fg-3">off</span>
                    )}
                  </span>
                  {r.lastRun ? (
                    <span
                      className="mt-0.5 block truncate text-[11px] text-fg-3"
                      title={r.lastResult ?? undefined}
                    >
                      {formatDate(r.lastRun)} · {r.lastResult}
                    </span>
                  ) : (
                    <span className="mt-0.5 block text-[11px] text-fg-3">
                      Not run yet
                    </span>
                  )}
                </button>
              </li>
            ))}
          </ul>
        </div>
        {selected && (
          <Editor
            key={selected.id || "new"}
            initial={selected}
            onSaved={(r) => {
              setSelected(r);
              refresh();
            }}
            onDeleted={() => {
              setSelected(null);
              refresh();
            }}
          />
        )}
      </div>
    </DialogFrame>
  );
}
