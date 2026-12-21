import { useEffect, useState } from "react";

export type ThemeChoice = "dark" | "light" | "system";
export type Density = "compact" | "default" | "comfortable";

/** Accent colours. Each has a shade for the dark and the light theme, both dark enough for white button text. */
export const ACCENTS = {
  blue: { name: "Blue", dark: "#4c8dff", light: "#2f6fe0" },
  teal: { name: "Teal", dark: "#1f9e90", light: "#0d7f72" },
  green: { name: "Green", dark: "#3a9f58", light: "#257a3e" },
  violet: { name: "Violet", dark: "#8b6cf6", light: "#6447d2" },
  orange: { name: "Orange", dark: "#e0702a", light: "#b65314" },
  pink: { name: "Pink", dark: "#e05596", light: "#b8336f" },
} as const;
export type AccentId = keyof typeof ACCENTS;
export const ACCENT_IDS = Object.keys(ACCENTS) as AccentId[];

export const isAccent = (v: unknown): v is AccentId => typeof v === "string" && v in ACCENTS;

const darkQuery = () => (typeof window !== "undefined" && window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null);

/** The theme actually shown: "system" follows Windows' app mode. */
export function resolveTheme(choice: ThemeChoice, systemDark: boolean): "dark" | "light" {
  return choice === "system" ? (systemDark ? "dark" : "light") : choice;
}

function hexToRgb(hex: string) {
  const n = parseInt(hex.slice(1), 16);
  return `${(n >> 16) & 255} ${(n >> 8) & 255} ${n & 255}`;
}

/** Follow Windows' light/dark app mode while the app runs. */
export function useSystemDark() {
  const [dark, setDark] = useState(() => darkQuery()?.matches ?? true);
  useEffect(() => {
    const q = darkQuery();
    if (!q) return;
    const on = (e: MediaQueryListEvent) => setDark(e.matches);
    q.addEventListener("change", on);
    return () => q.removeEventListener("change", on);
  }, []);
  return dark;
}

/** Put the theme, accent and density on the document. Returns the theme shown. */
export function useApplyAppearance(choice: ThemeChoice, accent: AccentId, density: Density) {
  const systemDark = useSystemDark();
  const theme = resolveTheme(choice, systemDark);
  useEffect(() => {
    const root = document.documentElement;
    root.classList.toggle("dark", theme === "dark");
    root.classList.toggle("light", theme === "light");
    root.style.colorScheme = theme;
    const a = ACCENTS[isAccent(accent) ? accent : "blue"];
    const color = theme === "dark" ? a.dark : a.light;
    root.style.setProperty("--accent", color);
    root.style.setProperty("--accent-soft", `rgb(${hexToRgb(color)} / ${theme === "dark" ? 0.16 : 0.14})`);
    root.classList.remove("density-compact", "density-comfortable");
    if (density !== "default") root.classList.add(`density-${density}`);
  }, [theme, accent, density]);
  return theme;
}
