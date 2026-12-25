# NEXUS — Testing

## Commands
```powershell
npx vitest run                          # frontend unit tests
npx tsc --noEmit -p .                   # typecheck
cd src-tauri; cargo test                # Rust unit + real-filesystem tests
cd src-tauri; cargo test -- --ignored   # also touches the real Recycle Bin, Credential Manager, this PC's SMB server (\\localhost\C$), badssl.com for refused certificates, and public FTP servers (read-only, anonymous)
# Real SFTP server on 127.0.0.1 for manual testing (new host key each run; user "nexus", password "nexus-dev"):
cd src-tauri; cargo run --example dev_sftp_server --features dev-sftp-server -- <folder> [port] [authorized_key.pub]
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
- Rust SFTP integration (7, `sftp/tests.rs`): a real SSH/SFTP server (`sftp/test_server.rs`, russh)
  on localhost — unknown key never accepted silently and wrong fingerprint refused; changed key refused
  until explicitly forgotten; missing/wrong password asks again; Test Connection steps (and no password
  in diagnostics); browse, hidden files, new folder, rename without overwrite, Recycle-Bin delete
  refused, permanent delete, root protected; disconnect; upload/download/replace/move between local and
  SFTP with byte comparison. Plus POSIX path rules and the connection/known-hosts store.
- Frontend (22, was 16): breadcrumbs, parent paths, formatting, natural sort, filtering, categories, error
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

## Manual verification log — SFTP (2026-12-20, `dev_sftp_server` on 127.0.0.1:2222)
| Scenario | Result |
|---|---|
| Quick connect `nexus@127.0.0.1:2222` fills host/port/user | Pass |
| Test connection (private key): stops at "Server identity" showing the exact fingerprint the server printed | Pass |
| Check and trust → re-test: all 5 steps pass | Pass |
| Save and connect → server root opens in the pane, tab named after the connection, SFTP capabilities in Properties | Pass |
| Upload 47.7 MB via "Copy to other pane" | Pass (size-verified, byte-identical, no `.nexus-partial`) |
| Download a folder from the server | Pass (byte-identical) |
| Server context menu offers only "Delete permanently" | Pass |
| Disconnect → pane shows "Not connected" + Connect → reconnects without prompting | Pass |
| Server restarted with a new host key → "identity has changed", both fingerprints, did not connect | Pass |
| Password prompt dialog, "remember" in Credential Manager | Not verified (automation can't type passwords; sandbox has no credential vault) |

## Manual verification log — SMB (2026-12-20, `\\localhost\E$\nexus-sandbox`)
- Quick connect with a UNC path switched the dialog to SMB and filled server + share. ✅
- Test connection: Connect (::1:445), Sign in (Windows account), Open share — all passed. ✅
- Save and connect opened the share; sidebar shows "SMB · \\localhost\E$". ✅
- At the share root, Up is disabled; Delete is listed as permanent (no Recycle Bin). ✅
- Not checked on screen: copy onto the share (covered by the live test), password prompt, a NAS.

## Manual verification log — windows, title bar, archives (2026-12-20)
- Top bar shows the logo, NEXUS, and minimize / maximize / close; the system title bar is gone. ✅
- `+` opened a new tab at the user folder (C:\Users\<name>). ✅
- "Move tab to a new window" opened a window showing only that tab and removed it from the main window;
  "Back to main window" closed it and the tab reappeared in the main window. ✅
- Not checked: dragging a tab out of / back into the main window with a real mouse.
- Typed a drive path into a pane that showed an SMB share → it switched to this PC (bug fixed this session). ✅
- Double-clicked a ZIP: it opened as a folder with the read-only banner (format, file count, sizes);
  Properties listed write operations as unsupported with the reason; Up returned to the containing folder. ✅
- Not checked on screen: RAR/7z/TAR (covered by unit tests, including a real WinRAR-made RAR fixture).

## Manual verification log — compress, analyzer (2026-12-20)
- Right-click a folder → Compress to ZIP… → default name accepted → `zipdemo.zip` appeared; Transfers shows
  Completed, 3 / 3 files, 3 size-verified; toast "Created zipdemo.zip". ✅
- Analyzer on the user folder (C:\Users\<name>): 181 GB, 926,719 files. Treemap and size list rendered; File types table
  (Other, Programs and data, Archives, Code, Images…) with counts, sizes and shares. ✅
- Largest files and Duplicates: see FEATURE_STATUS.md for their latest on-screen state.

## Manual verification log — 0.2, browser demo (2026-12-24)
- Typed "p" in a folder: the cursor jumped to Pictures. ✅
- Cut a folder, pasted it on the sample USB stick: 12 files, "12 verified by contents", source gone. ✅
- Pasted again: "Nothing to paste". Settings › Files shows Compare contents after copying: Never / Moves / Always. ✅
- Not checked: pasting into and from Windows Explorer (it would replace the owner's clipboard).

## Manual verification log — undo, browser demo (2026-12-24)
- With the keyboard only: new folder, opened it, pasted cut files into the empty folder. ✅
- The folder menu said `Undo move of "Videos"`; Ctrl+Z moved both files back; Ctrl+Z again removed the new folder. ✅
- Real Recycle Bin round trip: `cargo test --lib recycles_to_recycle_bin -- --ignored` (a file and a folder). ✅

## Needs a real mouse — drag and drop (from 0.2.1)
The owner confirmed on 2026-12-24 (0.2.1): files and folders to the desktop and from Explorer, between panes, and a folder
onto Bookmarks. Not separately confirmed: other programs than Explorer, server panes, Esc, tab windows.
Use copies of files you don't need.
1. A file, several files and a folder from a pane to the desktop, and to another program (mail, a browser upload box).
2. The same from Explorer onto a pane, onto a folder row, and onto a server pane.
3. Between two panes, onto a folder row, and a folder onto Bookmarks. Press Esc during one drag: nothing happens.
4. A tab window: drop a file there from the main window.

## Rules
Mocks are allowed in unit tests only. A provider is never marked working in FEATURE_STATUS.md
without a real integration test or on-screen verification.
