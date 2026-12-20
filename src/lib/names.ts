// Mirrors src-tauri/src/path_safety.rs validate_entry_name, for instant feedback.
// The backend re-validates; this is UX only.
const RESERVED = new Set(["CON", "PRN", "AUX", "NUL", ...Array.from({ length: 9 }, (_, i) => `COM${i + 1}`), ...Array.from({ length: 9 }, (_, i) => `LPT${i + 1}`)]);

export function validateName(name: string): string | null {
  if (!name) return "Enter a name.";
  if (name === "." || name === "..") return "That name refers to a folder location.";
  const bad = name.match(/[<>:"/\\|?*\u0000-\u001f]/);
  if (bad) return `Names can't contain ${JSON.stringify(bad[0])}.`;
  if (/[ .]$/.test(name)) return "Names can't end with a space or period.";
  if (RESERVED.has(name.split(".")[0]!.trimEnd().toUpperCase())) return "That is a reserved Windows device name.";
  if ([...name].length > 255) return "Names can be at most 255 characters.";
  return null;
}
