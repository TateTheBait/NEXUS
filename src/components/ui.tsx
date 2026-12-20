import * as Tooltip from "@radix-ui/react-tooltip";
import type { ButtonHTMLAttributes, ReactNode } from "react";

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
          active ? "bg-accent-soft text-accent" : ""
        } ${className}`}
        {...rest}
      >
        {children}
      </button>
    </Tip>
  );
}

/** Usage bar for capacity. Color shifts to amber/red as free space runs low, always with a text label alongside. */
export function UsageBar({ used, total }: { used: number; total: number }) {
  const pct = total > 0 ? Math.min(100, (used / total) * 100) : 0;
  const color = pct >= 95 ? "bg-danger" : pct >= 85 ? "bg-warning" : "bg-accent";
  return (
    <div className="h-1 w-full overflow-hidden rounded-full bg-bg-4" role="meter" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(pct)}>
      <div className={`h-full ${color}`} style={{ width: `${pct}%` }} />
    </div>
  );
}
