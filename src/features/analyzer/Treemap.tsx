import { TreemapChart } from "echarts/charts";
import { TooltipComponent } from "echarts/components";
import * as echarts from "echarts/core";
import { CanvasRenderer } from "echarts/renderers";
import { useEffect, useRef, useState } from "react";
import { formatBytes } from "../../lib/format";
import type { TreeNode } from "../../types/nexus";
import { categoryColor, cssColor } from "./colors";

echarts.use([TreemapChart, TooltipComponent, CanvasRenderer]);

interface Datum {
  name: string;
  value: number;
  nodeId: number;
  isDir: boolean;
  path: string;
  files: number;
  itemStyle?: { color: string };
  label?: { color: string };
  children?: Datum[];
}

/** Black or white, whichever can be read better on `fill` (#rrggbb). */
export function inkOn(fill: string): string {
  const [r, g, b] = [1, 3, 5].map((i) => (parseInt(fill.slice(i, i + 2), 16) / 255) ** 2.2);
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b! > 0.179 ? "#000" : "#fff";
}

function toData(n: TreeNode, colors: { dir: string; rest: string }): Datum {
  const color = n.isDir ? colors.dir : categoryColor(n.category);
  const d: Datum = {
    name: n.name,
    value: n.size,
    nodeId: n.id,
    isDir: n.isDir && !n.isLink,
    path: n.path,
    files: n.files,
    itemStyle: { color },
    label: { color: inkOn(color) },
  };
  if (n.children && n.children.length > 0) {
    d.children = n.children.filter((c) => c.size > 0).map((c) => toData(c, colors));
    if (n.rest && n.rest.size > 0) {
      d.children.push({ name: `${n.rest.count.toLocaleString()} smaller items`, value: n.rest.size, nodeId: -1, isDir: false, path: n.path, files: 0, itemStyle: { color: colors.rest }, label: { color: inkOn(colors.rest) } });
    }
  }
  return d;
}

/** Treemap of one folder (two levels deep). Clicking a folder opens it. */
export function Treemap({
  root,
  onOpenFolder,
  onContextItem,
}: {
  root: TreeNode;
  onOpenFolder: (id: number, name: string) => void;
  /** The item under the pointer (for the right-click menu), or null. */
  onContextItem?: (it: { path: string; name: string; isDir: boolean } | null) => void;
}) {
  const el = useRef<HTMLDivElement>(null);
  const chart = useRef<echarts.ECharts | null>(null);
  const openRef = useRef(onOpenFolder);
  openRef.current = onOpenFolder;
  const ctxRef = useRef(onContextItem);
  ctxRef.current = onContextItem;
  const [themeTick, setThemeTick] = useState(0);

  useEffect(() => {
    const c = echarts.init(el.current!, undefined, { renderer: "canvas" });
    chart.current = c;
    c.on("click", (p) => {
      const d = p.data as Datum | undefined;
      if (d?.isDir && d.nodeId >= 0) openRef.current(d.nodeId, d.name);
    });
    // The item under the pointer, for the right-click menu (which opens from the wrapper).
    c.on("mouseover", (p) => {
      const d = p.data as Datum | undefined;
      ctxRef.current?.(d && d.nodeId >= 0 ? { path: d.path, name: d.name, isDir: d.isDir } : null);
    });
    c.on("mouseout", () => ctxRef.current?.(null));
    c.on("globalout", () => ctxRef.current?.(null));
    const ro = new ResizeObserver(() => c.resize());
    ro.observe(el.current!);
    // Re-colour when the app switches between light and dark.
    const mo = new MutationObserver(() => setThemeTick((t) => t + 1));
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
    return () => {
      ro.disconnect();
      mo.disconnect();
      c.dispose();
      chart.current = null;
    };
  }, []);

  useEffect(() => {
    const c = chart.current;
    if (!c) return;
    const colors = { dir: cssColor("--analysis"), rest: cssColor("--neutral") };
    const text = cssColor("--text-1");
    const bg = cssColor("--bg-1");
    const data = (root.children ?? []).filter((k) => k.size > 0).map((k) => toData(k, colors));
    if (root.rest && root.rest.size > 0) data.push({ name: `${root.rest.count.toLocaleString()} smaller items`, value: root.rest.size, nodeId: -1, isDir: false, path: root.path, files: 0, itemStyle: { color: colors.rest }, label: { color: inkOn(colors.rest) } });
    c.setOption(
      {
        tooltip: {
          confine: true, // the pane clips anything outside the chart
          backgroundColor: cssColor("--bg-2"),
          borderColor: cssColor("--border-strong"),
          textStyle: { color: text, fontSize: 12 },
          formatter: (p: { data: Datum }) => {
            const d = p.data;
            // The gaps between boxes belong to ECharts' own root, which carries none of our data.
            if (d?.nodeId == null) return "";
            const share = root.size ? ((d.value / root.size) * 100).toFixed(1) : "0";
            const esc = (s: string) => s.replace(/[&<>"]/g, (ch) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[ch]!);
            return `<b>${esc(d.name)}</b><br/>${formatBytes(d.value)} · ${share}% of this folder${d.isDir ? `<br/>${d.files.toLocaleString()} files · click to open` : ""}<br/><span style="opacity:.7">Right-click for actions</span>`;
          },
        },
        series: [
          {
            type: "treemap",
            data,
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
            roam: false,
            nodeClick: false,
            breadcrumb: { show: false },
            animationDurationUpdate: matchMedia("(prefers-reduced-motion: reduce)").matches ? 0 : 300,
            label: { show: true, color: "#fff", fontSize: 11, overflow: "truncate", formatter: (p: { name: string; value: number }) => `${p.name}\n${formatBytes(p.value)}` },
            upperLabel: { show: true, height: 18, position: [4, 3], verticalAlign: "top", color: "#fff", fontSize: 11, overflow: "truncate" },
            itemStyle: { borderColor: bg, borderWidth: 1, gapWidth: 1 },
            levels: [
              { itemStyle: { borderColor: bg, borderWidth: 2, gapWidth: 2 }, upperLabel: { show: true } },
              { colorSaturation: [0.35, 0.6], itemStyle: { borderColorSaturation: 0.5, gapWidth: 1, borderWidth: 1 } },
            ],
          },
        ],
      },
      { notMerge: true },
    );
  }, [root, themeTick]);

  return <div ref={el} className="h-full w-full" role="img" aria-label={`Treemap of ${root.name}: the list beside it shows the same folders and files by size.`} />;
}
