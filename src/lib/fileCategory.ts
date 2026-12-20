// File-category classification. Category colors are a separate token family
// (--cat-*) and must never be confused with status colors.
export type FileCategory = "folder" | "image" | "video" | "audio" | "document" | "spreadsheet" | "archive" | "code" | "executable" | "other";

const MAP: Record<string, FileCategory> = {};
const add = (cat: FileCategory, exts: string) => exts.split(" ").forEach((e) => (MAP[e] = cat));
add("image", "png jpg jpeg gif bmp webp svg tif tiff heic heif raw cr2 nef arw ico avif psd");
add("video", "mp4 mkv mov avi wmv webm m4v mpg mpeg flv ts");
add("audio", "mp3 wav flac aac ogg m4a wma opus aiff");
add("document", "pdf doc docx txt md rtf odt pages epub");
add("spreadsheet", "xls xlsx csv ods numbers tsv");
add("archive", "zip 7z rar tar gz tgz xz bz2 zst iso cab");
add("code", "js ts tsx jsx rs py c cpp h hpp cs java go rb php html css scss json yaml yml toml xml sh ps1 bat sql lua");
add("executable", "exe msi dll sys com appx msix");

export function categoryOf(ext: string | null | undefined, isFolder: boolean): FileCategory {
  if (isFolder) return "folder";
  return (ext && MAP[ext.toLowerCase()]) || "other";
}
