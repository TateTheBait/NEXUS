import type { FileCategory } from "../../types/nexus";

export const CATEGORY_LABEL: Record<FileCategory, string> = {
  video: "Video",
  images: "Images",
  audio: "Audio",
  documents: "Documents",
  archives: "Archives",
  code: "Code",
  programs: "Programs and data",
  disk_images: "Disk images",
  other: "Other",
};

/** Design-system variable for each category (see DESIGN_SYSTEM.md). */
const VAR: Record<FileCategory, string> = {
  video: "--cat-video",
  images: "--cat-image",
  audio: "--cat-audio",
  documents: "--cat-document",
  archives: "--cat-archive",
  code: "--cat-code",
  programs: "--cat-executable",
  disk_images: "--cat-spreadsheet",
  other: "--cat-other",
};

export const categoryVar = (c: FileCategory | undefined) => `var(${VAR[c ?? "other"]})`;

/** Resolved colour (canvas drawing can't use CSS variables). */
export function cssColor(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || "#888";
}
export const categoryColor = (c: FileCategory | undefined) => cssColor(VAR[c ?? "other"]);
