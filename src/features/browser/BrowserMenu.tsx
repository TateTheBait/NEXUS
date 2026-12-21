import * as CM from "@radix-ui/react-context-menu";
import type { ReactNode } from "react";

const itemCls =
  "flex cursor-default select-none items-center justify-between gap-6 rounded-[3px] px-2 py-1 text-[12px] text-fg-1 outline-none data-[disabled]:text-fg-3 data-[highlighted]:bg-accent-soft";

export interface MenuItem {
  label: string;
  shortcut?: string;
  onSelect: () => void;
  disabled?: boolean | string;
  danger?: boolean;
}
export type MenuEntry = MenuItem | "sep";

export function BrowserMenu({ items, children, onOpen }: { items: () => MenuEntry[]; children: ReactNode; onOpen?: () => void }) {
  return (
    <CM.Root onOpenChange={(o) => o && onOpen?.()}>
      <CM.Trigger asChild>{children}</CM.Trigger>
      <CM.Portal>
        <CM.Content className="z-50 min-w-56 rounded-[4px] border border-line-strong bg-bg-2 p-1 shadow-2xl">
          {/* Content mounts only while open, so the items reflect the moment the menu opens. */}
          <Items items={items} />
        </CM.Content>
      </CM.Portal>
    </CM.Root>
  );
}

function Items({ items }: { items: () => MenuEntry[] }) {
  return (
    <>
      {items().map((it, i) =>
        it === "sep" ? (
          <CM.Separator key={`s${i}`} className="my-1 h-px bg-line" />
        ) : (
          <CM.Item
            key={it.label}
            className={`${itemCls} ${it.danger ? "data-[highlighted]:bg-[color-mix(in_srgb,var(--danger)_22%,transparent)] text-danger" : ""}`}
            disabled={!!it.disabled}
            title={typeof it.disabled === "string" ? it.disabled : undefined}
            onSelect={it.onSelect}
          >
            <span>{it.label}</span>
            {it.shortcut && <span className="text-[11px] text-fg-3">{it.shortcut}</span>}
          </CM.Item>
        ),
      )}
    </>
  );
}
