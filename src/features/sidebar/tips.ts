/** Short tips shown one at a time at the bottom of the sidebar. Each describes a real feature. */
export const TIPS: string[] = [
  "Ctrl+Tab goes to the next tab in any part of the window; Ctrl+W closes a tab.",
  "Ctrl with + or - makes everything larger or smaller; Ctrl+0 goes back.",
  "Space shows a large preview; the arrow keys go to the next file.",
  "Ctrl+Shift+P finds any command by typing a few letters of it.",
  "Select several items and press F2 to rename them together, with a preview.",
  "Drag files from a pane into Explorer, mail and other apps, or drop theirs onto a pane.",
  "Ctrl+Z undoes the last rename, move, copy, new folder or Recycle Bin delete; Ctrl+Y does it again.",
  "Ctrl+click or middle-click a folder to open it in a new tab.",
  "Right-click a bookmark to rename, reorder or remove it.",
  "Ctrl+D bookmarks the folder you're in, on any drive or server.",
  "F3 searches this folder and everything inside it.",
  "In a search tab, \"Containing text\" looks inside files, including Word, Excel and PowerPoint.",
  "Star a search to keep it under Saved searches.",
  "F6 moves the selection to the other pane; Shift+F6 copies it.",
  "Ctrl+Shift+2 shows large icons, Ctrl+Shift+6 the detail list.",
  "Ctrl+L lets you type a path; Ctrl+F filters the current folder.",
  "Alt+Left and Alt+Right go back and forward; Backspace, or “..” at the top of the list, goes up a folder.",
  "When dragging files, hold Ctrl to copy or Shift to move.",
  "A transfer that failed part-way? Retry continues where it stopped.",
  "Folder rules (the automation button in the title bar) move or copy matching files on a schedule.",
  "Select a file and open Properties to get its SHA-256 and compare it with a published one.",
  "Right-click a folder and choose Analyze storage to see what takes the space.",
  "ZIP, RAR, 7z and TAR archives open like folders.",
  "Shift+Del deletes permanently, after asking; Del uses the Recycle Bin.",
  "Save your tabs and panes as a named layout from the title bar.",
  "Settings has accent colours and a theme that follows Windows.",
  "A tab can move to its own window with the button next to the tabs.",
];

/** A shuffled order of tip indexes (Fisher–Yates) that doesn't start with `avoid`. */
export function shuffledOrder(count: number, avoid?: number, random: () => number = Math.random): number[] {
  const order = Array.from({ length: count }, (_, i) => i);
  for (let i = count - 1; i > 0; i--) {
    const j = Math.floor(random() * (i + 1));
    [order[i], order[j]] = [order[j]!, order[i]!];
  }
  if (count > 1 && order[0] === avoid) [order[0], order[1]] = [order[1]!, order[0]!];
  return order;
}
