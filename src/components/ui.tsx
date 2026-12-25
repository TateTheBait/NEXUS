import * as Tooltip from "@radix-ui/react-tooltip";
import { useLayoutEffect, useRef, type ButtonHTMLAttributes, type HTMLAttributes, type KeyboardEvent, type ReactNode } from "react";

export function Tip({ label, children, side = "bottom" }: { label: ReactNode; children: ReactNode; side?: "top" | "bottom" | "left" | "right" }) {
  return (
    <Tooltip.Root delayDuration={400}>
      <Tooltip.Trigger asChild>{children}</Tooltip.Trigger>
      <Tooltip.Portal>
        <Tooltip.Content
          side={side}
          sideOffset={4}
          className="z-50 max-w-xs rounded-[3px] border border-line-strong bg-bg-2 px-2 py-1 text-[12px] text-fg-1 shadow-lg"
        >
          {label}
        </Tooltip.Content>
      </Tooltip.Portal>
    </Tooltip.Root>
  );
}

interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  label: string;
  active?: boolean;
}

/** Square toolbar button. `label` is both the tooltip and the accessible name. */
export function IconButton({ label, active, className = "", children, ...rest }: IconButtonProps) {
  return (
    <Tip label={label}>
      <button
        type="button"
        aria-label={label}
        aria-pressed={active}
        className={`inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-[3px] text-fg-2 hover:bg-bg-3 hover:text-fg-1 disabled:pointer-events-none disabled:opacity-35 ${
          active ? "bg-accent-soft text-accent-text" : ""
        } ${className}`}
        {...rest}
      >
        {children}
      </button>
    </Tip>
  );
}

/**
 * A row of tabs or a group of choices made of buttons (role "tab" or "radio"). As in Windows,
 * Tab stops once, at the chosen one, and the arrow keys choose.
 */
export function Choices({ role, children, ...rest }: HTMLAttributes<HTMLDivElement> & { role: "tablist" | "radiogroup"; "aria-label": string }) {
  const box = useRef<HTMLDivElement>(null);
  const items = () => [...(box.current?.querySelectorAll<HTMLButtonElement>('[role="tab"], [role="radio"]') ?? [])].filter((b) => !b.disabled);
  useLayoutEffect(() => {
    const all = items();
    const chosen = all.find((b) => b.getAttribute(role === "tablist" ? "aria-selected" : "aria-checked") === "true") ?? all[0];
    for (const b of all) b.tabIndex = b === chosen ? 0 : -1;
  });
  const onKeyDown = (e: KeyboardEvent) => {
    const all = items();
    const at = all.indexOf(document.activeElement as HTMLButtonElement);
    if (at < 0 || e.ctrlKey || e.altKey || e.shiftKey) return;
    const to = { ArrowRight: at + 1, ArrowDown: at + 1, ArrowLeft: at - 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    e.stopPropagation();
    const next = all[(to + all.length) % all.length]!;
    next.focus();
    next.click();
  };
  return (
    <div ref={box} role={role} onKeyDown={onKeyDown} {...rest}>
      {children}
    </div>
  );
}

/** Usage bar for capacity. Color shifts to amber/red as free space runs low. The text beside it says the same, so screen readers skip it. */
export function UsageBar({ used, total }: { used: number; total: number }) {
  const pct = total > 0 ? Math.min(100, (used / total) * 100) : 0;
  const color = pct >= 95 ? "bg-danger" : pct >= 85 ? "bg-warning" : "bg-accent";
  return (
    <div className="usage-bar h-1 w-full overflow-hidden rounded-full bg-bg-4" aria-hidden>
      <div className={`h-full ${color}`} style={{ width: `${pct}%` }} />
    </div>
  );
}
