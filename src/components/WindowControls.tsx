import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { useEffect, useState } from "react";

const btn = "flex h-full w-11 items-center justify-center text-fg-2 transition-colors hover:bg-bg-3 hover:text-fg-1 focus-visible:outline-none focus-visible:bg-bg-3";

/** Minimize / maximize / close, drawn as part of the app's own title bar. */
export function WindowControls() {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    const w = getCurrentWindow();
    w.isMaximized().then(setMaximized, () => {});
    const un = w.onResized(() => w.isMaximized().then(setMaximized, () => {}));
    return () => {
      un.then((f) => f());
    };
  }, []);
  const w = () => getCurrentWindow();
  return (
    <div className="ml-1 flex h-full self-stretch" role="group" aria-label="Window">
      <button type="button" className={btn} aria-label="Minimize" title="Minimize" onClick={() => w().minimize()}>
        <Minus size={15} strokeWidth={1.6} />
      </button>
      <button type="button" className={btn} aria-label={maximized ? "Restore" : "Maximize"} title={maximized ? "Restore" : "Maximize"} onClick={() => w().toggleMaximize()}>
        {maximized ? <Copy size={12} strokeWidth={1.6} className="-scale-x-100" /> : <Square size={12} strokeWidth={1.6} />}
      </button>
      <button type="button" className={`${btn} hover:!bg-[#c42b1c] hover:!text-white`} aria-label="Close" title="Close" onClick={() => w().close()}>
        <X size={16} strokeWidth={1.6} />
      </button>
    </div>
  );
}

/** The NEXUS mark (the same artwork as the app icon). */
export function Logo({ size = 18 }: { size?: number }) {
  return <img src={`${import.meta.env.BASE_URL}nexus.svg`} width={size} height={size} alt="" draggable={false} className="shrink-0 select-none" />;
}
