import {
  Disc3, File, FileArchive, FileAudio, FileCode, FileImage, FileSpreadsheet, FileText, FileVideo, Folder,
  FolderSymlink, HardDrive, Link2, MemoryStick, Network, Cog, Usb, type LucideIcon,
} from "lucide-react";
import { categoryOf, type FileCategory } from "../lib/fileCategory";
import { useSystemIcon } from "../lib/systemIcons";
import { isContainer, type DriveType, type Entry } from "../types/nexus";

const CATEGORY_ICON: Record<FileCategory, LucideIcon> = {
  folder: Folder,
  image: FileImage,
  video: FileVideo,
  audio: FileAudio,
  document: FileText,
  spreadsheet: FileSpreadsheet,
  archive: FileArchive,
  code: FileCode,
  executable: Cog,
  other: File,
};

/**
 * Icon for a file or folder. With `providerId`, Windows' own icon is used where
 * there is one (and the preference is on); the built-in icon shows meanwhile.
 */
export function EntryIcon({ entry, size = 15, providerId }: { entry: Entry; size?: number; providerId?: string }) {
  const sys = useSystemIcon(providerId, entry, size);
  if (sys) return <img src={sys} width={size} height={size} alt="" draggable={false} className="shrink-0 object-contain" aria-hidden />;
  return <BuiltInIcon entry={entry} size={size} />;
}

function BuiltInIcon({ entry, size }: { entry: Entry; size: number }) {
  const folder = isContainer(entry);
  const cat = categoryOf(entry.extension, folder);
  const Icon = entry.kind === "link" ? (folder ? FolderSymlink : Link2) : CATEGORY_ICON[cat];
  return <Icon size={size} strokeWidth={1.75} style={{ color: `var(--cat-${cat})` }} className="shrink-0" aria-hidden />;
}

export function DriveIcon({ type, size = 15 }: { type: DriveType; size?: number }) {
  const Icon = type === "removable" ? Usb : type === "network" ? Network : type === "optical" ? Disc3 : type === "ram_disk" ? MemoryStick : HardDrive;
  // Network locations use cyan (remote/network activity); others neutral.
  return <Icon size={size} strokeWidth={1.75} className={`shrink-0 ${type === "network" ? "text-network" : "text-fg-2"}`} aria-hidden />;
}
