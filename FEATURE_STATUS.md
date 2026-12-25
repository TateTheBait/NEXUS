# NEXUS — Feature Status

Legend: ✅ done (works in the app and tested) · 🟡 partial (code exists; not fully verified or incomplete) · ⬜ not started

_Last updated: 2026-12-20. "Verified" = seen working in the running app (`npm run tauri dev`)._

## Phases 1–2 — Shell and local browsing (committed in 5bce667)

| Feature | Status | Notes |
|---|---|---|
| Tauri 2 + React + TS + Vite scaffold, deps | ✅ | 0 npm audit vulnerabilities. |
| Typed error model (operation, provider, category, message, detail, hint) | ✅ | Errors surface as toasts and inline screens. |
| Provider capability contract (24 capabilities, native/managed/planned/unsupported) | ✅ | Per location, shown in Properties. |
| Local provider: list, stat; volume discovery; FAT/exFAT limitations | ✅ | C: NTFS, D:/E: exFAT. Mapped network drives untested (none present). |
| App shell, design tokens, dark/light, Inter typeface | ✅ | |
| Dual-pane Dockview workspace, tabs, presets, properties toggle | ✅ | |
| Virtualized list, sorting, responsive columns, selection model | ✅ | |
| Navigation: double-click into folders, typed address bar paths, breadcrumbs | ✅ | Verified on screen this session. |
| Filter (Ctrl+F), density setting, open file with default app | 🟡 | Implemented; not checked on screen. |
| Open and edit files from every provider in other apps: Open (Windows default app), Edit (remembered editor), Edit with… (detected VS Code, VS Code Insiders, Cursor, Zed, Sublime Text, Notepad++, Notepad, plus editors you add by path; VS Code suggested for text and code, with a link to its site if missing), Open with… (Windows' own app chooser, including "Always use") | 🟡 | Unit-tested. Detection checked on this PC (VS Code, Notepad++, Notepad found). Menus and dialog not yet seen on screen. |
| Remote editing: this PC and shares open the real file; SFTP files open as a working copy that is uploaded on every save (temporary name, size check, then replace); a server copy changed since opening is never overwritten: Keep both / Replace with mine / Use the server's; failed uploads retry on the next save or Upload now; unsent edits survive a restart; archive files open as read-only copies. Transfers › Editing lists sessions. | 🟡 | Unit-tested end to end against a local stand-in server (upload on save, conflict, keep both, restart recovery, read-only). Not yet tried against a real SFTP server. Working copies over 1 GB are refused. |

## Phase 3 — Local file operations and transfer engine (uncommitted)

| Feature | Status | Notes |
|---|---|---|
| New folder (Ctrl+Shift+N, context menu) with name validation | ✅ | Invalid names (e.g. `:`) blocked in the dialog and in Rust. |
| Rename (F2) — never overwrites | ✅ | |
| Delete to Recycle Bin (Del) | ✅ | Verified: file appears in Recycle Bin with original location. |
| Permanent delete (Shift+Del), confirmation with Cancel focused | ✅ | |
| Refuse non-permanent delete where no Recycle Bin exists | 🟡 | Unit-tested; no Recycle-Bin-less volume used on screen. |
| Copy/move via context menu (to other pane), F6 (move) / Shift+F6 (copy) to the other pane, and Ctrl+C/X/V | ✅ | F6 keys not yet pressed on screen. Bytes verified identical; no partial files left. |
| Conflict dialog: skip / replace / keep both / cancel, apply to remaining | ✅ | "Keep both" verified (`notes (2).txt`). |
| Same-volume move (rename) | ✅ | |
| Cross-volume move: copy → verify → delete source | 🟡 | Unit-tested only. |
| Transfers panel: progress, speed/ETA, verified count, errors, pause/resume/cancel/retry, clear | 🟡 | Completed jobs verified; pause/resume on a large job not yet seen. |
| Transfers toolbar button with active count; completion toasts; listing refresh | ✅ | |
| Drag-and-drop between panes (Explorer rules; Ctrl = copy, Shift = move) | 🟡 | Not verified (automation couldn't drive native drag). |
| Context menus (rows and background), capability-gated with reasons | ✅ | |
| Transfer history kept across restarts (newest 500, in SQLite): what, where, result, files/bytes, size-checked count, first 20 problems; open destination, remove one, clear all (confirmed) | ✅ | Unit-tested (update by job, pruning, clearing). History tab seen on screen (empty state). |
| Checksums in Properties for one selected file on any provider (this PC, shares, SFTP, inside archives): SHA-256 (default), SHA-512, SHA-1, MD5 in one pass, with progress and Stop; copy each value; paste a published hash (bare, `sha256sum` or BSD line) to see match / no match. MD5 and SHA-1 labelled as not tamper-proof. Online-only files refused (reading would download them) | 🟡 | Unit-tested (known test vectors, a 3 MB file across buffer boundaries, stop, folders/missing files refused, pasted formats and comparison). Not yet seen on screen: background automation can't select a file row. |
| Resumable transfers: a copy or move that fails part-way (connection lost, drive removed, disk full) keeps its partial file, named after the source's size and date, and says so; Retry continues from it after comparing its last 256 KB with the source, otherwise starts the file over. Works between this PC, shares and SFTP in any direction; a move still deletes the source only after the finished copy is verified. Cancel still removes the partial file. The Transfers panel shows "N resumed" | ✅ | Unit-tested: a source that fails after 1.5 MB during a move, then Retry finishing it byte-identical; a damaged partial and another version's partial are not continued; SFTP upload and download resumed against the test server. Not seen on screen (needs a real interruption). |

## Bookmarks (replaces Quick access)

| Feature | Status | Notes |
|---|---|---|
| Stored in SQLite; default folders seeded once | ✅ | |
| Remove a bookmark (including defaults); restore defaults | ✅ | Verified: removed Music, restore re-added only Music. |
| Add current folder (+ button, Ctrl+D, background context menu), add folder (row menu) | ✅ | Duplicate refused with a clear message. |
| Any provider (stored as provider + path; remote bookmarks get a network/server icon) | 🟡 | SFTP bookmarks supported (Ctrl+D on a server folder); not verified on screen. |
| Rename, move up/down (context menu); drag to reorder; drag folders onto Bookmarks | 🟡 | Implemented; not verified on screen. |
| Ctrl/middle-click opens in new tab | 🟡 | Not verified on screen. |

## Workspace windows and title bar

| Feature | Status | Notes |
|---|---|---|
| Integrated title bar: logo, NEXUS name, minimize / maximize-restore / close in the app's own top bar (no system title bar) | ✅ | Verified on screen. Drag the empty top-bar area to move the window; double-click toggles maximize. |
| App logo (`src-tauri/icons/nexus.svg`) used in the top bar, tab windows and as the page icon | ✅ | Replaces the placeholder "N" box. |
| `+` next to the tabs opens a new tab at the home folder | ✅ | Verified on screen. |
| Move a tab to its own window (button next to the tabs, or drag the tab outside the main window) | 🟡 | Button verified on screen (the window shows only that tab). Dragging out needs a real-mouse check. |
| Put a tab back in the main window (button in the tab window, or drag its tab chip onto the main window) | 🟡 | Button verified on screen. Drag back needs a real-mouse check. |
| Settings dialog (gear in the title bar): theme Dark / Light / follow Windows, six accent colours (each with a dark- and light-theme shade, white text kept at ≥ 3:1 contrast), row spacing, Windows icons, hidden items, default editor (or ask each time) and removing added editors, where NEXUS keeps its data (Show in Explorer), clearing transfer history. Changes apply at once | ✅ | Unit-tested (theme resolution, accent list, contrast). Verified on screen: light theme with violet accent across the app, Data and Editors sections showing this PC's real paths and editors. |
| Tab windows follow the main window's theme, accent, density and hidden-items settings | 🟡 | Implemented through the `storage` event; not checked on screen. |

## Archives (Phase 7)

| Feature | Status | Notes |
|---|---|---|
| Open ZIP, RAR, 7z, TAR, TAR.GZ/TGZ, TAR.BZ2, TAR.XZ, TAR.ZST, and single .gz/.bz2/.xz/.zst files as read-only folders (double-click or "Open archive") | ✅ ZIP verified on screen; all formats unit-tested | 13 Rust tests, including a real WinRAR-made solid RAR5 fixture and a 7z made by the 7z library. |
| Unsafe entry names (absolute, drive letters, `..`, reserved names), links, device files and duplicates are never exposed; counted and listed in the archive banner | ✅ | Unit-tested for ZIP and TAR. |
| Extract by copying/dragging out through the transfer queue | ✅ | Unit-tested for every format. Moving out is refused (archives are read-only). |
| Size check on every extracted file (stops "archive bombs"); ZIP CRC-32 check; RAR/7z/gzip/xz/zstd checksums verified by their decoders | ✅ | Unit-tested (damaged ZIP entry, inflation past declared size). |
| Non-ZIP formats unpack once to `%TEMP%\NEXUS-archives\<process id>` after a free-space check; removed when the archive is replaced or NEXUS restarts | ✅ | Unit-tested; folders of NEXUS processes still running are never removed. |
| Up from an archive's top folder returns to the folder that holds it | ✅ | Verified on screen. |
| Compress… (selection menu) to ZIP; also 7z (LZMA2), TAR, TAR.GZ, TAR.BZ2, TAR.XZ, TAR.ZST — the name's ending picks the type. 7z/TAR: every file's CRC-32 computed while writing and compared on read-back; long names via GNU headers; links and special files skipped and reported. 7-Zip 23.01 tested every 7z and TAR file NEXUS made as OK (it has no Zstandard support, so .tar.zst was checked with Windows `tar` instead). ZIP: a transfer job with progress, pause/cancel/retry; written to `.nexus-partial`, read back and every entry's CRC-32 verified, then renamed into place; never overwrites without a decision | ✅ | Verified on screen (zipdemo → zipdemo.zip, 3/3 verified). 2 Rust tests (content, empty folders, conflict Skip / Keep both, refusing unsupported names, SFTP destinations, archives inside the folder being compressed, unreadable sources), plus a round trip for each 7z/TAR type through NEXUS's own archive reader. The new types not yet tried from the menu on screen. |
| Password-protected archives: classic ZIP encryption (ZipCrypto), WinZip AES ZIP (AES-128/192/256, AE-1 and AE-2, the MAC checked on every file), RAR and 7z AES-256, including RAR and 7z archives whose file list is encrypted. The archive bar shows how many files are protected with "Enter password"; the password is checked against one encrypted file (decrypted in full and CRC-checked), kept in memory only while the archive is open (wiped on close, "Forget password" to drop it sooner), never saved, logged or shown | 🟡 | Unit-tested with real fixtures (7-Zip ZipCrypto stored + deflate, AES-256 and AES-128 ZIP stored + deflate, a tampered AES ZIP failing its MAC, 7z with encrypted files and with an encrypted file list; the unrar crate's encrypted RAR samples): wrong passwords refused and not kept, message never contains the password, lock forgets it. Password dialog not exercised on screen (automation doesn't type passwords). |
| Multi-part RAR, editing archives | ⬜ | Reported as unsupported with a reason. |

## Later phases (not started)

| Feature | Status |
|---|---|
| SQLite for settings, bookmarks, connections, known hosts, transfer history and named layouts | ✅ | The working layout itself is still autosaved in the webview store for instant start-up. |
| Named layouts: save the current tabs and panes under a name, open or delete them from the title bar | 🟡 | Unit-tested storage; menu seen on screen. Saving from the menu not yet confirmed on screen. |
| Storage analyzer (scan, treemap, largest files, file types, duplicates) | ✅ | Unit-tested (7 Rust tests incl. junction loop, true duplicates, delete/rename upkeep). Verified on screen: map, largest files and types on a 926k-file scan; duplicate search on a test folder. Scans survive moving the tab to another window and are freed when the tab closes; restored tabs only attach to a scan of their own folder. |
| Acting on analysis results: right-click any item in the map, the list beside it, Largest files or Duplicates → open in new tab / current pane / analyze sub-folder / open file / Explorer / copy path / rename / Recycle Bin / delete permanently; hover buttons (new tab, Explorer, delete); F2 and Del on a focused row; clicking a file type lists its largest files. Deletes and renames update the analysis (totals, map, lists, duplicate sets) without a rescan. | ✅ | Verified on screen: menus on list rows and treemap cells, open in new tab, Recycle Bin from the menu and from a duplicate row, with totals and duplicate sets updating. Rename from the analyzer is unit-tested (backend) but not yet seen on screen. |
| File previews in Properties (text, code, JSON pretty-printed, Markdown as text, images incl. SVG) for this PC, shares, SFTP and inside archives; bounded reads (256 KB text, 20 MB images), binary files detected | 🟡 | Code preview verified on screen; images and other providers unit-tested / not yet seen. Office files: see the next row. |
| Office previews: Word (.docx) and PowerPoint (.pptx) as text, Excel (.xlsx) as a grid with a sheet picker (first 200 rows × 40 columns); from any provider; nothing executed (macros, links, embedded objects ignored); up to 50 MB; older .doc/.xls/.ppt explained as unsupported | 🟡 | Unit-tested with generated documents (text, entities, slide order, shared strings, booleans, sheet switching, damaged files). Not yet seen on screen. |
| PDF, video and audio previews in Properties (built-in WebView2 PDF viewer and players), streamed from any provider through a private `nexus://` scheme: per-run token, PDF/video/audio types only, `nosniff`, byte ranges for seeking (8 MB per response); online-only files refused | 🟡 | Protocol unit-tested (token, ranges, refusing HTML and missing files). Not yet seen on screen. Players support MP4/H.264, WebM, MP3, WAV, FLAC, Ogg, AAC; other formats show "open with its app". |
| Grid view per pane (toolbar button, Ctrl+Shift+2 / Ctrl+Shift+6 as in Explorer): tiles with thumbnails for images (JPEG, PNG, GIF, WebP, AVIF, BMP, ICO, SVG; up to 20 MB) on every provider, shared selection, keys (arrows move by tile and row), drag-and-drop and context menu; tile size follows the density setting | ✅ | Verified on screen (background): grid with folder icons and photo thumbnails. Thumbnails are decoded and shrunk in the view, three at a time. |
| Windows icons (title-bar toggle, on by default): programs, shortcuts and .ico files show their own icon (this PC and shares); every other file shows its type's registered icon, also on SFTP and in archives; large icons in the grid | ✅ | Verified on screen in list and grid; unit-tested against real Windows icons. |
| Online-only cloud files (OneDrive placeholders) are flagged; previews and thumbnails skip them, so browsing never downloads them | 🟡 | Backend refuses reads; unit-tested logic, not yet seen with a placeholder on screen. |
| Search by name in a folder and everything inside it, on every provider (this PC, shares, SFTP, archives): words or wildcards (`*.jpg`, `report_??.pdf`), files/folders filter, match case; live results, stop, 10,000-result cap; links not followed; files never opened. Toolbar button, F3 / Ctrl+Shift+F, right-click "Search this folder", and "Search the folders inside" when the filter finds nothing. Results have the same right-click actions as the analyzer (open, new tab, Explorer, copy path, rename, delete). | ✅ | Unit-tested (matching rules, recursion, filters, limit, forget). Verified on screen: *.png in Pictures, 412 found in 11 folders. Search tabs stay in the main window. |
| Search inside files: "Containing text" in the search tab, with an optional name filter (e.g. `*.log`); reads text files and Word/Excel/PowerPoint (.docx/.xlsx/.pptx) up to 50 MB on any provider; binaries, larger files and online-only files are skipped and counted; each hit shows the first matching line, its number and how many more lines match | 🟡 | Unit-tested (text, Office, binary skipped, name filter). Seen on screen: field, files-only lock, "4 files read" status on a folder of images. Snippet rows not yet seen on screen. |
| Saved searches: the star in a search tab saves the folder, name filter, text, case and kind under a name; they appear under Saved searches in the sidebar, where a click runs them again in a new tab and × removes them (with confirmation). Stored in SQLite (schema v4) | 🟡 | Unit-tested (save, trim, validation, delete). Verified on screen: saving from the search tab, stored in the database, listed in the sidebar after restart; re-running from the sidebar not yet clicked. |
| Folder rules (automation): title-bar button opens a list of rules. A rule moves or copies the files directly in one folder whose names match (words or wildcards, optional match case) into another folder, on this PC, a share or SFTP; files changed in the last N minutes, unfinished downloads (`.crdownload`, `.part`, …) and Office lock files are left alone; a name already in the destination is skipped or kept as both. Run by hand or every 5 min … weekly while NEXUS is open; a run is skipped while the previous one's transfer is still going. Preview lists the files a run would take. Runs go through the transfer queue, so moves keep the copy-verify-then-delete rule; last run and result shown per rule. Stored in SQLite (schema v5) | ✅ | Unit-tested (validation, matching, age and partial-file rules, planning cap, storage round trip). Verified on screen: create a rule, Preview (first "2 changed too recently", then the 2 files after backdating), Run now moved report-1 and left report-2 where a same-named file existed, delete with confirmation. The age field can't be typed into by background automation. |
| Folder comparison: right-click a pane's background → Compare with other pane opens a tab listing every item that is only left, only right, newer on one side, different, file vs folder, or the same (filters with counts). Any two providers (this PC, shares, SFTP, archives). Same size and time (±2 s) counts as same; "Compare contents" reads same-size files byte by byte. Windows names pair regardless of case. Links and special files are listed as skipped, never followed; unreadable folders are reported. Select rows → Copy to left / right runs verified copies in Transfers after a confirmation that counts what will be replaced; nothing is ever deleted | 🟡 | Unit-tested in Rust (every difference kind, case pairing, content mode catching same-size/same-time changes, nested folders refused) and vitest (path joining, filters, copy planning per destination folder). Not yet seen on screen: background automation can't right-click. |
| Folder monitoring (live refresh): every pane's folder refreshes by itself when anything changes it. This PC and shares: Windows change notifications (falls back to polling if a share's server doesn't send them); SFTP: re-read every 5 s and compared by name, size and time; archives: not watched (they don't change while open). A burst of changes is one refresh; a dropped connection isn't treated as a change. The Refresh button's tooltip says how the folder is watched | 🟡 | 3 Rust tests on the real filesystem (50-file burst → one event, nothing after stop; polling notices new, changed and removed files; archives skipped). Not yet seen on screen. |
| Scheduled synchronization: a folder rule can "Sync the whole folder": one-way, at every depth, by hand or on the rule's schedule while NEXUS is open, between any two of this PC, shares and SFTP. Copies what is only in the source (new folders whole); with "Replace older copies" also files newer in the source (replaced atomically by the transfer). Never deletes, never moves, never replaces a destination file that is newer or the same age — those are counted and reported. Skips files changed in the last N minutes and unfinished downloads. Preview lists what would be copied and replaced; a run that finds unreadable folders syncs nothing | 🟡 | Rust test on the real filesystem (new files, new nested folder, newer file replaced, destination-newer and destination-only files kept, fresh and .part files skipped, second run "Already in sync", skip mode reports instead of copying, invalid option mixes refused) and vitest (form). Not yet seen on screen. |
| SFTP permissions and free space in Properties: owner, group and Unix mode (`rwxr-x---` and octal) of the selected item; change it with a Read/Write/Execute grid or octal digits, with a confirmation that warns when the owner loses access; links refused (chmod would change the target); the mode is read back and a server that silently ignores chmod is reported. Free space for the folder when the server offers statvfs@openssh.com, otherwise "doesn't report free space". Capability labels corrected: editing, search and checksums now show as available on this PC, SFTP and archives (they shipped earlier); what remains planned says what to use instead | 🟡 | Rust test against the built-in SFTP server (read, change, read back, out-of-range refused, ignored chmod detected, no statvfs → none, missing file) and vitest (mode text and octal). Not yet seen on screen against a real server. |
| Storage analysis on SFTP servers and inside archives: the same Analyze tab (sizes by folder, file types, largest files, duplicates, delete/rename from the results) now works on every location. This PC and shares are still walked with Windows directly (faster, sees online-only files); servers and archives through NEXUS's file layer, with server-style paths | 🟡 | Rust test through the built-in SFTP server (counts, sizes, `/` paths, tree, duplicate pair found by content) plus the existing analyzer tests. Not yet seen on screen. |
| Windows attributes and access in Properties (this PC and shares): Read-only (files) and Hidden checkboxes change the attribute and are read back; "Show who has access" lists the owner and each allow/deny entry (account, Full control / Modify / Read & execute / Read / Write / Special, inherited or not), view only, pointing to Explorer's Security tab for changes. With this, no capability is labelled "Not yet" any more | 🟡 | 3 Rust tests (rights labels, reading a real file's owner and entries, toggling both attributes and reading them back, missing file). Not yet seen on screen. |
| Tips bar at the bottom of the sidebar: 20 short tips about real features, shown one at a time in random order (no repeat until all were shown), changing every 10 s; pauses while hovered, focused or the window is hidden; "Next tip" button; no fade when Windows animations are off | ✅ | Unit-tested (shuffle, no immediate repeat, tip length). Verified on screen: rotates by itself and with Next tip. |
| Moving tabs to their own window and back | ✅ | Fixed: popped-out windows couldn't close or go back (a missing window permission; covered by a test). Returning tabs go back into the group they left; closing the main window closes tab windows. Verified on screen: "Back to main window" closes the window. |
| Packaging: NSIS installer (`npm run tauri build -- --bundles nsis`) | 🟡 | Builds `NEXUS_0.1.0_x64-setup.exe` (3.5 MB). Unsigned (Windows SmartScreen will warn). Silent per-user install (`/S`, no admin) to `%LOCALAPPDATA%\\NEXUS` verified on the dev PC; the installed app starts, responds and shows drives and folders. Not yet tried on a clean PC. MSI not built. |

## Connections and SFTP (Phase 4)

| Feature | Status | Notes |
|---|---|---|
| SMB connections (Windows sign-in or user/password) | ✅ | Verified on screen: `\\localhost\E$\nexus-sandbox` pasted into Quick connect fills SMB fields; Test connection shows Connect / Sign in / Open share; Save and connect opens the share; Up disabled at the share root; delete shown as permanent. Live tests (`cargo test -- --ignored smb::live`) cover browse, create/rename/delete, out-of-share refusal, a verified upload, wrong password, unreachable server. |
| SMB password prompt and Credential Manager | 🟡 | Same dialogs as SFTP; not verified on screen (automation can't type into password fields). |
| Saved connections in SQLite (no secrets) | ✅ | Integration-tested. |
| Sidebar "Remote & cloud": list, status dot, connect on click, context menu (connect/disconnect/edit/forget key/delete) | ✅ | Verified on screen (connect, disconnect). Edit/delete not clicked on screen. |
| Connection dialog: Quick connect parser, field tooltips, help panel | ✅ | Verified on screen; parser unit-tested. |
| Guided Connect: “What are you trying to connect?” (NAS/network folder, remote server, hosting account, OneDrive, Google Drive, Dropbox, S3-compatible, something else) picks SMB or SFTP, or explains honestly that NEXUS can't connect to it directly yet (with the desktop-app alternative where one exists); then Where → Sign in → Check and save, each step validated with a plain-language reason (e.g. `sftp://` in the address). Guided/Quick switch keeps everything typed; the last choice is remembered | 🟡 | Step logic unit-tested (`guided.test.ts`). Not yet seen on screen. |
| Test connection with step diagnostics | ✅ | Verified on screen; integration-tested (incl. unreachable port, wrong password). |
| Host-key verification: confirm unknown, refuse changed, explicit forget | ✅ | Verified on screen and integration-tested. Fingerprint must match the one shown. |
| Password sign-in, password prompt, "wrong password" retry | 🟡 | Integration-tested. The prompt dialog was not exercised on screen (automation can't type into password fields). |
| Private key sign-in | ✅ | Verified on screen with an unencrypted ed25519 key. Encrypted keys: passphrase path implemented, not tested. |
| Windows Credential Manager storage ("remember") | 🟡 | Implemented; its test is `#[ignore]` because the development sandbox has no credential vault (`cmdkey` fails there too). Run `cargo test -- --ignored vault` in a normal terminal. Not verified on screen. |
| Browse server folders, hidden dot-files, links shown | ✅ | Verified on screen. |
| New folder, rename (never overwrites), permanent delete (Recycle-Bin delete refused) | ✅ | Integration-tested; delete menu wording verified on screen. |
| Upload / download / server-to-server copy and move through the transfer queue | ✅ | Upload (47.7 MB) and folder download verified on screen, bytes identical, no temp files left. Moves integration-tested. |
| Cut/paste and drag-and-drop across providers | 🟡 | Implemented; not verified on screen. |
| "Not connected" screen with Connect button | ✅ | Verified on screen. |
| Sign in with the SSH agent: keys loaded in Windows' OpenSSH Authentication Agent (named pipe) or Pageant; each key offered until one is accepted; no key path or secret stored; clear messages when no agent runs or it holds no keys | 🟡 | Integration-tested against an agent on a private named pipe and the SFTP test server (no agent, empty agent, wrong key, right key). Seen on screen: the option, and Test connection reporting that no agent runs on this PC (its service is disabled). Not yet signed in through the real Windows agent or Pageant. |
| Resume interrupted uploads and downloads | ✅ | See Phase 3 "Resumable transfers". |
| Connection states in the sidebar: Connected, Connecting, Reconnecting, Sign-in needed, Error, Unavailable, Not connected — each with words and the reason (never a secret). A dropped SFTP session reconnects by itself (immediately, then after 3 s and 10 s) using the password held in memory for that session, a saved password, a key without passphrase or the agent; otherwise it shows "Sign-in needed". Disconnecting wipes the in-memory password | 🟡 | Integration-tested (drop → reconnect, wrong password → sign-in needed, no server → unavailable). Not seen on screen. |
| Replacing a file on servers whose posix-rename fails (fixes "Could not access" on upload/save over an existing file) | ✅ | Reproduced with a test server that fails posix-rename; failed before the fix, passes after. |
| SFTP two-factor sign-in: keyboard-interactive questions other than the first password (one-time codes, several questions) are shown in a dialog while the server waits (~110 s); also after a key or password when the server asks for a second step. Answers go only to the server, never stored or logged; Cancel stops the sign-in; background reconnects can't answer and ask the user to connect. Host certificates via `@cert-authority` (see PROVIDER_SUPPORT). Permissions: see the SFTP permissions row | 🟡 | Rust tests against the built-in server: password + code (only the code is put to the user), wrong code, cancel, connection test; certificates: trusted, wrong signer, expired, wrong host, revoked authority; host pattern matching incl. hashed entries. Not yet tried against a real two-factor server or a real certificate authority. |

## Browser demo

| Feature | Status | Notes |
|---|---|---|
| Browser demo with simulated files (`npm run demo`) | ✅ | 10 vitest tests. Seen on screen: browsing, host-key and two-factor dialogs, transfer, comparison, storage map, picture grid and preview. Not simulated: editing in desktop apps, tab windows, resuming transfers, PDF and video previews. |

## 0.2 — Trust and everyday work

| Feature | Status | Notes |
|---|---|---|
| Conflicts checked when each file is put in place (two moved items with one name, files appearing meanwhile) | ✅ | Tests failed before the fix. |
| Source and destination being the same file by two routes is refused | ✅ | Test failed before the fix (the only copy was deleted). |
| Read back and compare (SHA-256): never / moves / always, in Settings › Files | ✅ | Default: moves. Also catches a resumed part that differs. The read may come from Windows' cache. |
| Source changed during a copy: copy discarded, source kept | ✅ | Unit-tested. |
| Copies and extracted files keep Windows' "came from the internet" mark | ✅ | Unit-tested for copies; not storable on FAT/exFAT or servers. |
| Remote editing: a save during an upload is uploaded too; damaged state never deletes edits; failed uploads retry every 20 s | ✅ | First two have tests that failed before. |
| Replacing a server file keeps its Unix permissions | ✅ | Test failed before the fix. |
| Failed replace on servers without posix-rename puts the old file back | ✅ | Tested against the built-in SFTP server. |
| One NEXUS at a time; a second start shows the first | ✅ | Unit-tested. |
| Files on the Windows clipboard, both ways with Explorer | 🟡 | Format and choice of clipboard unit-tested; not yet pasted in Explorer by hand. |
| Type to jump; selection and arrow keys no longer re-sort the folder | ✅ | Unit-tested. |
| Undo (Ctrl+Z) for rename, new folder, move and Recycle Bin delete, on this PC, shares and servers | ✅ | Unit-tested, incl. a move to the built-in SFTP server and back, and a real Recycle Bin round trip. Used on screen in the demo, not yet in the desktop app. The last 50 actions, until NEXUS closes. Copies, permanent deletes and folder rules can't be undone. |
| Keyboard stays on the pane when a folder opens; shortcuts work in an empty folder | ✅ | Used on screen in the demo. |
| Drag files out to Explorer and other programs (this PC and shares), with a switch in Settings › Files | ✅ | Windows reads the right files back from the drag data (unit test). The owner dragged files and folders to the desktop with a real mouse (0.2.1). NEXUS never deletes the originals itself. |
| Drop files from other programs onto a pane or folder: always a copy, through the transfer queue | ✅ | The page side was checked with simulated drops; the owner dropped files and folders from Explorer (0.2.1). Dropping onto a server pane is not separately confirmed. |
| Drop folders onto Bookmarks | ✅ | The drag didn't allow the "link" drop it asked for; fixed, and confirmed by the owner with a real mouse (0.2.1). |
