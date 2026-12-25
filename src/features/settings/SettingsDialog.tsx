import { useQuery } from "@tanstack/react-query";
import { Check, FolderOpen, Monitor, Moon, Sun, Trash2 } from "lucide-react";
import { useEffect, useState } from "react";
import { create } from "zustand";
import { btn, DialogFrame } from "../../components/DialogHost";
import { Choices, IconButton } from "../../components/ui";
import { ACCENT_IDS, ACCENTS, resolveTheme, useSystemDark, type ThemeChoice } from "../../lib/appearance";
import { api } from "../../lib/ipc";
import { queryClient } from "../../lib/queryClient";
import { refreshEditors, useEdits } from "../../stores/edits";
import { confirmDialog, toast, toastError } from "../../stores/ui";
import { useWorkspace, type Density } from "../../stores/workspace";
import type { VerifyMode } from "../../types/nexus";

export const useSettingsDialog = create<{ open: boolean; setOpen: (o: boolean) => void }>((set) => ({ open: false, setOpen: (open) => set({ open }) }));
export const openSettings = () => useSettingsDialog.getState().setOpen(true);

const SECTIONS = ["Appearance", "Files", "Editors", "Data", "Updates"] as const;
type Section = (typeof SECTIONS)[number];

function Row({ label, hint, children }: { label: string; hint?: React.ReactNode; children: React.ReactNode }) {
  return (
    <div className="flex items-start justify-between gap-4 border-b border-line py-2.5 last:border-0">
      <div className="min-w-0">
        <div className="text-fg-1">{label}</div>
        {hint && <div className="mt-0.5 text-[11.5px] text-fg-3">{hint}</div>}
      </div>
      <div className="shrink-0">{children}</div>
    </div>
  );
}

function Segmented<T extends string>({ label, value, options, onChange }: { label: string; value: T; options: { value: T; label: string; icon?: React.ReactNode }[]; onChange: (v: T) => void }) {
  return (
    <Choices role="radiogroup" aria-label={label} className="flex rounded-[3px] border border-line bg-bg-0 p-0.5">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={value === o.value}
          onClick={() => onChange(o.value)}
          className={`flex items-center gap-1 rounded-[2px] px-2 py-0.5 text-[12px] ${value === o.value ? "bg-accent-fill text-white" : "text-fg-2 hover:bg-bg-3 hover:text-fg-1"}`}
        >
          {o.icon}
          {o.label}
        </button>
      ))}
    </Choices>
  );
}

function Switch({ label, checked, onChange }: { label: string; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      onClick={() => onChange(!checked)}
      className={`relative h-[18px] w-8 rounded-full transition-colors ${checked ? "bg-accent" : "bg-bg-3 ring-1 ring-line-strong"}`}
    >
      <span className={`absolute top-[2px] h-[14px] w-[14px] rounded-full bg-white shadow transition-all ${checked ? "left-[16px]" : "left-[2px]"}`} />
    </button>
  );
}

function Appearance() {
  const ws = useWorkspace();
  const systemDark = useSystemDark();
  const shown = resolveTheme(ws.theme, systemDark);
  return (
    <>
      <Row label="Theme" hint={ws.theme === "system" ? `Following Windows (currently ${shown}).` : undefined}>
        <Segmented<ThemeChoice>
          label="Theme"
          value={ws.theme}
          onChange={ws.setTheme}
          options={[
            { value: "dark", label: "Dark", icon: <Moon size={12} /> },
            { value: "light", label: "Light", icon: <Sun size={12} /> },
            { value: "system", label: "Windows", icon: <Monitor size={12} /> },
          ]}
        />
      </Row>
      <Row label="Accent colour" hint="Selection, focus and buttons.">
        <Choices role="radiogroup" aria-label="Accent colour" className="flex gap-1.5">
          {ACCENT_IDS.map((id) => {
            const a = ACCENTS[id];
            const on = ws.accent === id;
            return (
              <button
                key={id}
                type="button"
                role="radio"
                aria-checked={on}
                aria-label={a.name}
                title={a.name}
                onClick={() => ws.setAccent(id)}
                style={{ background: shown === "dark" ? a.dark : a.light }}
                className={`grid h-6 w-6 place-items-center rounded-full ${on ? "ring-2 ring-fg-1 ring-offset-2 ring-offset-bg-2" : "hover:brightness-110"}`}
              >
                {on && <Check size={13} className="text-white" />}
              </button>
            );
          })}
        </Choices>
      </Row>
      <Row label="Row spacing" hint="How tightly file lists are packed.">
        <Segmented<Density>
          label="Row spacing"
          value={ws.density}
          onChange={ws.setDensity}
          options={[
            { value: "compact", label: "Compact" },
            { value: "default", label: "Default" },
            { value: "comfortable", label: "Comfortable" },
          ]}
        />
      </Row>
      <Row label="Windows icons for files and folders" hint="Off: NEXUS's own icons, which don't need to ask Windows.">
        <Switch label="Windows icons for files and folders" checked={ws.systemIcons} onChange={ws.setSystemIcons} />
      </Row>
    </>
  );
}

function Files() {
  const ws = useWorkspace();
  const verify = useQuery({ queryKey: ["verifyMode"], queryFn: api.transferVerifyMode });
  const setVerify = async (mode: VerifyMode) => {
    try {
      await api.transferSetVerifyMode(mode);
      queryClient.setQueryData(["verifyMode"], mode);
    } catch (e) {
      toastError(e, "Couldn't change the setting");
    }
  };
  return (
    <>
      <Row label="Show hidden items" hint="Files and folders marked hidden, and names starting with a dot.">
        <Switch label="Show hidden items" checked={ws.showHidden} onChange={ws.setShowHidden} />
      </Row>
      <Row label="Drag files to other programs" hint="Files on this PC and on shares can be dropped into Explorer, mail and other apps. Turn it off if dragging inside NEXUS misbehaves.">
        <Switch label="Drag files to other programs" checked={ws.dragOut} onChange={ws.setDragOut} />
      </Row>
      <Row
        label="Compare contents after copying"
        hint="Reads each copy back and compares it with the original (SHA-256). Slower, above all on servers. Sizes are always checked. Moves within one drive or server don't copy anything."
      >
        {verify.data && (
          <Segmented<VerifyMode>
            label="Compare contents after copying"
            value={verify.data}
            onChange={setVerify}
            options={[
              { value: "size", label: "Never" },
              { value: "moves", label: "Moves" },
              { value: "always", label: "Always" },
            ]}
          />
        )}
      </Row>
      <p className="pt-2.5 text-[11.5px] text-fg-3">
        NEXUS always asks before replacing a file, deleting permanently or deleting from a server, and only removes the source of a move once the copy is verified. These
        protections can't be turned off.
      </p>
    </>
  );
}

function Editors() {
  const list = useEdits((s) => s.editors);
  useEffect(() => void refreshEditors(), []);
  const setDefault = async (id: string | null) => {
    try {
      await api.editorSetDefault(id);
      refreshEditors();
    } catch (e) {
      toastError(e, "Couldn't change the editor");
    }
  };
  return (
    <>
      <p className="pb-2 text-[11.5px] text-fg-3">“Edit” in the right-click menu uses the default editor. To add another program, use “Edit with…” on any file.</p>
      {!list && <p className="text-fg-3">Looking for editors…</p>}
      {list && (
        <ul role="radiogroup" aria-label="Default editor" className="max-h-64 overflow-y-auto rounded-[3px] border border-line">
          <li className="border-b border-line">
            <label className="flex cursor-pointer items-center gap-2 px-2 py-1.5 hover:bg-bg-3">
              <input type="radio" name="default-editor" className="accent-[var(--accent)]" checked={!list.defaultEditor} onChange={() => setDefault(null)} />
              <span className="text-fg-1">Ask each time</span>
            </label>
          </li>
          {list.editors.map((e) => (
            <li key={e.id} className="flex items-center border-b border-line last:border-0 hover:bg-bg-3">
              <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 px-2 py-1.5">
                <input type="radio" name="default-editor" className="accent-[var(--accent)]" checked={list.defaultEditor === e.id} onChange={() => setDefault(e.id)} />
                <span className="min-w-0 flex-1">
                  <span className="text-fg-1">{e.name}</span>
                  <span className="block truncate font-mono text-[10.5px] text-fg-3" title={e.path}>
                    {e.path}
                  </span>
                </span>
              </label>
              {e.id.startsWith("custom:") && (
                <IconButton
                  label={`Remove ${e.name} from this list`}
                  onClick={async () => {
                    const next = await api.editorRemove(e.id).catch((err) => (toastError(err), null));
                    if (next) useEdits.getState().setEditors(next);
                  }}
                >
                  <Trash2 size={13} />
                </IconButton>
              )}
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

function Data() {
  const info = useQuery({ queryKey: ["appInfo"], queryFn: api.appInfo });
  const clearHistory = async () => {
    const ok = await confirmDialog({ title: "Clear transfer history?", body: "The list of finished copies and moves is removed. Your files are not affected.", confirmLabel: "Clear history" });
    if (!ok) return;
    try {
      const n = await api.transferHistoryClear();
      queryClient.invalidateQueries({ queryKey: ["transferHistory"] });
      toast({ tone: "success", title: n === 1 ? "1 entry removed" : `${n} entries removed` });
    } catch (e) {
      toastError(e, "Couldn't clear the history");
    }
  };
  return (
    <>
      <Row label="Settings, bookmarks, connections and history" hint={info.data?.database ?? (info.isError ? "Location unavailable." : "…")}>
        <button
          type="button"
          className={`${btn.secondary} flex items-center gap-1`}
          disabled={!info.data?.database}
          onClick={() => info.data?.database && api.revealInExplorer(info.data.database).catch((e) => toastError(e))}
        >
          <FolderOpen size={12} /> Show in Explorer
        </button>
      </Row>
      <Row label="Passwords and keys" hint="Kept in Windows Credential Manager, never in the NEXUS database. To remove one, edit the connection and turn off “Remember”.">
        <span />
      </Row>
      <Row label="Transfer history" hint="Finished copies and moves (newest 500).">
        <button type="button" className={btn.secondary} onClick={clearHistory}>
          Clear…
        </button>
      </Row>
      {info.data && <p className="pt-2.5 text-[11.5px] text-fg-3">NEXUS {info.data.version}</p>}
    </>
  );
}

function Updates() {
  const ws = useWorkspace();
  const info = useQuery({ queryKey: ["appInfo"], queryFn: api.appInfo });
  const [state, setState] = useState<"idle" | "asking" | { newer: string | null }>("idle");
  const check = async () => {
    setState("asking");
    try {
      setState(await api.updateCheck());
    } catch (e) {
      setState("idle");
      toastError(e, "Couldn't check for updates");
    }
  };
  const newer = typeof state === "object" ? state.newer : null;
  return (
    <>
      <Row label={info.data ? `This is NEXUS ${info.data.version}` : "NEXUS"} hint={<span role="status">{state === "asking" ? "Asking GitHub…" : typeof state === "string" ? "Asks GitHub for the latest release." : newer ? `NEXUS ${newer} is available.` : "You have the latest version."}</span>}>
        {newer ? (
          <button type="button" className={btn.primary} onClick={() => api.updateOpenPage().catch((e) => toastError(e))}>
            Open download page
          </button>
        ) : (
          <button type="button" className={btn.secondary} disabled={state === "asking"} onClick={check}>
            Check now
          </button>
        )}
      </Row>
      <Row label="Check once a day" hint="While NEXUS is open. GitHub sees your network address and NEXUS's version number, nothing else.">
        <Switch label="Check for updates once a day" checked={ws.checkUpdates} onChange={ws.setCheckUpdates} />
      </Row>
      <p className="pt-2.5 text-[11.5px] text-fg-3">NEXUS doesn't download or install updates by itself. The installer keeps your settings, bookmarks and connections.</p>
    </>
  );
}

/** Preferences: appearance, files, editors and NEXUS's own data. Changes apply at once. */
export function SettingsDialog() {
  const { open, setOpen } = useSettingsDialog();
  const [section, setSection] = useState<Section>("Appearance");
  if (!open) return null;
  return (
    <DialogFrame title="Settings" onClose={() => setOpen(false)} width={620}>
      <div className="flex min-h-[320px] gap-4">
        <nav aria-label="Settings sections" className="flex w-32 shrink-0 flex-col gap-0.5 border-r border-line pr-3">
          {SECTIONS.map((s) => (
            <button
              key={s}
              type="button"
              aria-current={section === s ? "page" : undefined}
              onClick={() => setSection(s)}
              className={`rounded-[3px] px-2 py-1 text-left ${section === s ? "bg-accent-soft text-fg-1" : "text-fg-2 hover:bg-bg-3 hover:text-fg-1"}`}
            >
              {s}
            </button>
          ))}
        </nav>
        <section aria-label={section} className="min-w-0 flex-1">
          {section === "Appearance" && <Appearance />}
          {section === "Files" && <Files />}
          {section === "Editors" && <Editors />}
          {section === "Data" && <Data />}
          {section === "Updates" && <Updates />}
        </section>
      </div>
      <div className="mt-3 flex justify-end">
        <button type="button" className={btn.primary} onClick={() => setOpen(false)}>
          Done
        </button>
      </div>
    </DialogFrame>
  );
}
