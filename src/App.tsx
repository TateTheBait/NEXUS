import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import * as Tooltip from "@radix-ui/react-tooltip";
import { Columns2, Moon, PanelRight, Rows3, Square, Sun } from "lucide-react";
import { useEffect } from "react";
import { IconButton } from "./components/ui";
import { Sidebar } from "./features/sidebar/Sidebar";
import { applyPreset, toggleProperties } from "./features/workspace/dock";
import { defaultLocations, Workspace } from "./features/workspace/Workspace";
import { useWorkspace, type Density } from "./stores/workspace";

const queryClient = new QueryClient({
  defaultOptions: { queries: { refetchOnWindowFocus: true } },
});

const DENSITIES: Density[] = ["compact", "default", "comfortable"];

function TopBar() {
  const ws = useWorkspace();
  const preset = async (p: "single" | "dual") => applyPreset(p, await defaultLocations());
  return (
    <header className="flex h-9 shrink-0 items-center gap-1 border-b border-line bg-bg-0 px-3">
      <div className="mr-3 flex items-center gap-2">
        <div className="flex h-5 w-5 items-center justify-center rounded-[3px] bg-accent text-[11px] font-bold text-white" aria-hidden>
          N
        </div>
        <span className="text-[12px] font-semibold tracking-[0.12em] text-fg-1">NEXUS</span>
      </div>
      <div className="flex items-center gap-0.5" role="toolbar" aria-label="Layout">
        <IconButton label="Single pane" onClick={() => preset("single")}>
          <Square size={14} />
        </IconButton>
        <IconButton label="Dual pane" onClick={() => preset("dual")}>
          <Columns2 size={14} />
        </IconButton>
        <IconButton label="Show or hide properties" onClick={toggleProperties}>
          <PanelRight size={14} />
        </IconButton>
      </div>
      <div className="ml-auto flex items-center gap-0.5" role="toolbar" aria-label="View">
        <label className="mr-2 flex cursor-pointer items-center gap-1.5 text-[12px] text-fg-2">
          <input type="checkbox" className="accent-[var(--accent)]" checked={ws.showHidden} onChange={(e) => ws.setShowHidden(e.target.checked)} />
          Hidden items
        </label>
        <IconButton
          label={`Row density: ${ws.density}`}
          onClick={() => ws.setDensity(DENSITIES[(DENSITIES.indexOf(ws.density) + 1) % DENSITIES.length]!)}
        >
          <Rows3 size={14} />
        </IconButton>
        <IconButton label={ws.theme === "dark" ? "Switch to light theme" : "Switch to dark theme"} onClick={() => ws.setTheme(ws.theme === "dark" ? "light" : "dark")}>
          {ws.theme === "dark" ? <Sun size={14} /> : <Moon size={14} />}
        </IconButton>
      </div>
    </header>
  );
}

export default function App() {
  const theme = useWorkspace((s) => s.theme);
  const density = useWorkspace((s) => s.density);
  useEffect(() => {
    const root = document.documentElement;
    root.classList.toggle("dark", theme === "dark");
    root.classList.toggle("light", theme === "light");
    root.classList.remove("density-compact", "density-comfortable");
    if (density !== "default") root.classList.add(`density-${density}`);
  }, [theme, density]);

  return (
    <QueryClientProvider client={queryClient}>
      <Tooltip.Provider>
        <div className="flex h-full flex-col">
          <TopBar />
          <div className="flex min-h-0 flex-1">
            <Sidebar />
            <main className="min-w-0 flex-1">
              <Workspace />
            </main>
          </div>
        </div>
      </Tooltip.Provider>
    </QueryClientProvider>
  );
}
