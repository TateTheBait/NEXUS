// Entry point of the browser demo (demo.html). The desktop app never loads this.
import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { MAIN_PREFS_KEY, mainPrefs } from "../lib/tabWindow";
import { createBackend } from "./backend";
import "@fontsource-variable/inter";
import "../styles.css";
import "./demo.css";

const REPO = "https://github.com/TateTheBait/NEXUS";

// The files start fresh on every load, so panes from last time would point at
// things that are gone. Appearance choices are kept.
const prefs = { ...mainPrefs(), panes: {}, activePaneId: null };
localStorage.removeItem("nexus.layout.v1");
localStorage.setItem(MAIN_PREFS_KEY, JSON.stringify({ state: prefs, version: 1 }));

mockWindows("main");
const backend = createBackend((event, payload) => void emit(event, payload));
mockIPC((cmd, args) => backend.invoke(cmd, args), { shouldMockEvents: true });

function DemoBar() {
  return (
    <div role="note" className="flex shrink-0 flex-wrap items-center gap-x-2 border-b border-line bg-accent-soft px-3 py-1 text-[12px] text-fg-1">
      <strong className="font-semibold">Browser demo</strong>
      <span className="text-fg-2">Sample files and servers, simulated in this page. It can't see your files or reach real servers, and it resets when you reload.</span>
      <a className="ml-auto text-accent underline-offset-2 hover:underline" href={REPO} target="_blank" rel="noreferrer">
        NEXUS on GitHub
      </a>
    </div>
  );
}

// Loaded after the simulated backend is in place.
const { default: App } = await import("../App");
const { refuseStrayFiles } = await import("../features/browser/dnd");
refuseStrayFiles();
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <div className="flex h-full flex-col">
      <DemoBar />
      <div className="min-h-0 flex-1">
        <App />
      </div>
    </div>
  </StrictMode>,
);
