import { DockviewDefaultTab, type IDockviewPanelHeaderProps } from "dockview-react";
import { useEffect, useRef } from "react";

/**
 * Dockview's own tab, made usable without a mouse: its element gets the role and state that
 * screen readers need, the arrow keys go along the tabs, and Delete closes one.
 */
export function TabHeader(props: IDockviewPanelHeaderProps) {
  const inner = useRef<HTMLDivElement>(null);
  const { api } = props;
  useEffect(() => {
    const tab = inner.current?.closest<HTMLElement>(".dv-tab");
    if (!tab) return;
    tab.setAttribute("role", "tab");
    tab.setAttribute("aria-keyshortcuts", "Delete");
    tab.parentElement?.setAttribute("role", "tablist");
    const show = () => {
      // Shown in its group; the group itself may not be the active one.
      const on = api.group.activePanel?.id === api.id;
      tab.setAttribute("aria-selected", String(on));
      tab.tabIndex = on ? 0 : -1;
    };
    const name = () => tab.setAttribute("aria-label", api.title ?? "Tab");
    show();
    name();
    const key = (e: KeyboardEvent) => {
      if (e.target !== tab || e.ctrlKey || e.altKey || e.shiftKey) return;
      const all = [...(tab.parentElement?.querySelectorAll<HTMLElement>(".dv-tab") ?? [])];
      const at = all.indexOf(tab);
      const to = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: all.length - 1 }[e.key];
      if (e.key === "Enter" || e.key === " ") api.setActive();
      else if (e.key === "Delete") {
        const next = all[at + 1] ?? all[at - 1];
        api.close();
        next?.focus();
      } else if (to !== undefined) all[(to + all.length) % all.length]?.focus();
      else return;
      e.preventDefault();
    };
    tab.addEventListener("keydown", key);
    const subs = [api.onDidVisibilityChange(show), api.onDidActiveChange(show), api.onDidGroupChange(show), api.onDidTitleChange(name)];
    return () => {
      tab.removeEventListener("keydown", key);
      subs.forEach((s) => s.dispose());
    };
  }, [api]);
  return (
    <div ref={inner} className="contents">
      <DockviewDefaultTab {...props} />
    </div>
  );
}
