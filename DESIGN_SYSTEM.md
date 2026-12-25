# NEXUS — Design System

Tokens live in `src/styles.css` as CSS variables and are exposed to Tailwind via `@theme inline`
(e.g. `bg-bg-2`, `text-fg-3`, `text-success`). Never hardcode hex colors in components.

## Surfaces (dark / light)
| Token | Use |
|---|---|
| `--bg-0` | Window chrome, top bar, input wells |
| `--bg-1` | Panels, list background |
| `--bg-2` | Toolbars, headers, footers, tooltips |
| `--bg-3` / `--bg-4` | Hover / pressed, scrollbar thumb |
| `--border`, `--border-strong` | Dividers |
| `--field` | Edge of anything that can be typed in (≥ 3:1) |
| `--text-1/2/3` | Primary / secondary / tertiary text |

## Semantic status colors
| Token | Meaning — use only for this |
|---|---|
| `--accent` (blue by default; teal, green, violet, orange or pink in Settings) | Navigation, selection, active tab, focus ring, primary buttons. Set on `<html>` by `useApplyAppearance` (src/lib/appearance.ts) with a separate shade per theme. |
| `--accent-text`, `--accent-fill`, `--danger-fill` | The accent as text or an icon; behind white text (buttons). Never `text-accent` or white on `bg-accent`: some shades can't be read that way. |
| `--success` (green) | Completed, verified, healthy, "Native" capability |
| `--warning` (amber) | Pending, conflicts, incomplete, unstable, "Not yet" capability, low disk space (≥85%) |
| `--danger` (red) | Errors, destructive actions, failed transfers, critical disk space (≥95%) |
| `--network` (cyan) | Network/remote storage, transfer activity, mapped UNC paths |
| `--analysis` (purple) | Analyzer, duplicates, classification |
| `--neutral` (gray) | Inactive, disabled, "Unsupported" capability |

Rule: every color-coded state also has an icon or text label (e.g. capability badges show
icon + "Native" / "Not yet" / "Unsupported"; usage bars have "X free of Y" text).

## File-category colors (separate family)
`--cat-folder, -image, -video, -audio, -document, -spreadsheet, -archive, -code, -executable, -other`.
Used for file icons and (later) analyzer charts. Never used to signal status.

## Accessibility
- Contrast: 4.5:1 for text, 3:1 for icons, field edges and focus outlines, in both themes, for all six accents and on
  selected rows. `src/lib/contrast.test.ts` reads the colours from `styles.css`, so a colour that is too pale fails there.
- Focus is always visible: don't write `outline-none` without something at least as clear in its place.
- Tabs and choices made of buttons use `Choices` (components/ui.tsx): one Tab stop, arrow keys choose.
- A background alone vanishes in Windows contrast themes. State goes in `aria-selected`, `aria-checked`, `aria-pressed`
  or `aria-current`, which the `forced-colors` rules in `styles.css` draw.
- The file list keeps the keyboard and names the current item with `aria-activedescendant`.

## Shape, type, density
- Radius 3–4 px. No gradients, no glass, no decorative animation (spinners only for real work).
- Font: Inter Variable (bundled via `@fontsource-variable/inter`, features `cv11`, `ss01`), falling back to Segoe UI Variable / Segoe UI; mono: Cascadia Mono. Base 13 px.
- Row heights: compact 22 px, default 26 px, comfortable 30 px (`--row-h`, density classes on `<html>`).

## Title bar and logo
- No system title bar: the 36 px top bar is the drag region and holds the logo (`/nexus.svg`, the app
  icon), "NEXUS", the view toolbar and Windows-style controls (46 × 36 px; Close turns `#c42b1c` on hover).
- Tab windows use the same bar with the tab's own chip, a "Back to main window" button and the controls.

## Dockview
Theme class `dockview-theme-nexus` maps Dockview variables to tokens; the active tab gets a 2 px
accent top line. A `+` before the tabs opens a new tab at the home folder; an
"open in new window" button sits at the right of each group's tab bar.
