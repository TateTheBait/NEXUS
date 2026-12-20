# NEXUS — Testing

## Commands
```powershell
npx vitest run                          # frontend unit tests
npx tsc --noEmit -p .                   # typecheck
cd src-tauri; cargo test                # Rust unit + real-filesystem tests
cd src-tauri; cargo test -- --ignored   # also touches the real Recycle Bin (leaves one test file there)
npm run tauri dev                       # run the app
```
Install deps with `npx npm@10.9.4 install` (npm 10.7 crashes on this lockfile).
Rust: ensure `%USERPROFILE%\.cargo\bin` is on PATH.

## What is covered automatically
- Rust (33): capability declarations; path-name validation and traversal blocking; local listing on real
  temp dirs; FAT/exFAT and read-only capability rules; live volume query; file ops (create, duplicate
  refusal, rename without overwrite, case-only rename, permanent delete, refusing drive roots);
  transfer engine (tree copy + verification, never overwriting without a decision, apply-to-remaining,
  copy into same folder → keep both, same-volume move, merge-move keeping skipped sources, refusing copy
  into itself / other providers, cancel while waiting + retry, starting outside a Tokio runtime);
  SQLite bookmarks (seed once, restore, add/rename/move, duplicates, persistence to disk).
- Frontend (16): breadcrumbs, parent paths, formatting, natural sort, filtering, categories, error
  normalization, pane history, selection model, name validation, drag copy/move rules.

## Manual verification log (2026-12-20, sandbox `E:\nexus-sandbox`)
| Scenario | Result |
|---|---|
| Bookmark current folder (+), duplicate refused, remove default, restore defaults | Pass |
| Typed path in address bar; double-click into folder | Pass |
| Copy 3 items (incl. 47.7 MB file and a subfolder) to other pane via context menu | Pass after fixing a crash (see PROJECT_STATE) |
| Conflict → Keep both | Pass (`notes (2).txt`, original untouched, bytes identical) |
| Delete → Recycle Bin on E: (fixed exFAT drive with `$RECYCLE.BIN`) | Pass (restorable) |
| Cut + paste into subfolder (same-volume move) | Pass |
| New folder with invalid then valid name; F2 rename; Shift+Del permanent delete | Pass |
| Keyboard focus returns to the list after dialogs | Pass after fix |
| Drag-and-drop between panes | Not verified (automation limitation) |

## Rules
Mocks are allowed in unit tests only. A provider is never marked working in FEATURE_STATUS.md
without a real integration test or on-screen verification.
