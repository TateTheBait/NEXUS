import { describe, expect, it } from "vitest";
import type { EditorList } from "../../types/nexus";
import { isTextFile, suggestedEditor } from "./openFile";

describe("isTextFile", () => {
  it("knows text, code and config files", () => {
    for (const n of ["notes.txt", "App.TSX", "nginx.conf", "docker-compose.yml", "Dockerfile", ".bashrc", ".env", "script.ps1"]) expect(isTextFile(n), n).toBe(true);
  });
  it("leaves media and documents to their own apps", () => {
    for (const n of ["photo.jpg", "movie.mp4", "report.pdf", "data.xlsx", "setup.exe", "archive.zip"]) expect(isTextFile(n), n).toBe(false);
  });
});

describe("suggestedEditor", () => {
  const ed = (id: string, codeEditor = true) => ({ id, name: id, path: `C:\\${id}.exe`, codeEditor });
  it("prefers the remembered editor, then VS Code, then any code editor", () => {
    const list: EditorList = { editors: [ed("notepad", false), ed("notepadpp"), ed("vscode")], defaultEditor: null };
    expect(suggestedEditor(list)?.id).toBe("vscode");
    expect(suggestedEditor({ ...list, defaultEditor: "notepad" })?.id).toBe("notepad");
    expect(suggestedEditor({ editors: [ed("notepad", false), ed("notepadpp")], defaultEditor: null })?.id).toBe("notepadpp");
    expect(suggestedEditor({ editors: [], defaultEditor: null })).toBeNull();
  });
});
