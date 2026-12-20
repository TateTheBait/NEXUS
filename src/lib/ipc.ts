// Typed wrappers around Tauri commands. Components never call `invoke` directly.
import { invoke } from "@tauri-apps/api/core";
import type { CapabilitySet, Entry, KnownFolder, Listing, NexusError, ProviderInfo, Volume } from "../types/nexus";

export function toNexusError(err: unknown): NexusError {
  if (err && typeof err === "object" && "kind" in err && "message" in err) {
    return err as NexusError;
  }
  return { kind: "internal", message: "Something went wrong talking to the NEXUS backend.", detail: String(err) };
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (err) {
    throw toNexusError(err);
  }
}

export const api = {
  listProviders: () => call<ProviderInfo[]>("list_providers"),
  listVolumes: () => call<Volume[]>("list_volumes"),
  knownFolders: () => call<KnownFolder[]>("known_folders"),
  listDirectory: (providerId: string, path: string) => call<Listing>("list_directory", { providerId, path }),
  statEntry: (providerId: string, path: string) => call<Entry>("stat_entry", { providerId, path }),
  getCapabilities: (providerId: string, path: string) => call<CapabilitySet>("get_capabilities", { providerId, path }),
  openWithSystem: (providerId: string, path: string) => call<void>("open_with_system", { providerId, path }),
  revealInExplorer: (path: string) => call<void>("reveal_in_explorer", { path }),
};
