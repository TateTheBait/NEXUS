import { useQuery } from "@tanstack/react-query";
import { api } from "../lib/ipc";
import type { NexusError } from "../types/nexus";

export const qk = {
  volumes: ["volumes"] as const,
  knownFolders: ["knownFolders"] as const,
  bookmarks: ["bookmarks"] as const,
  connections: ["connections"] as const,
  cloudServices: ["cloud-services"] as const,
  archives: ["archives"] as const,
  listing: (providerId: string, path: string) => ["listing", providerId, path] as const,
  capabilities: (providerId: string, path: string) => ["capabilities", providerId, path] as const,
};

export function useVolumes() {
  // Poll so drives that are plugged in or removed appear without a manual refresh.
  return useQuery({ queryKey: qk.volumes, queryFn: api.listVolumes, refetchInterval: 5000 });
}

export function useKnownFolders() {
  return useQuery({ queryKey: qk.knownFolders, queryFn: api.knownFolders, staleTime: Infinity });
}

export function useListing(providerId: string, path: string | undefined) {
  return useQuery<Awaited<ReturnType<typeof api.listDirectory>>, NexusError>({
    queryKey: qk.listing(providerId, path ?? ""),
    queryFn: () => api.listDirectory(providerId, path!),
    enabled: !!path,
    staleTime: 2000,
    retry: false,
  });
}

export function useCapabilities(providerId: string, path: string | undefined) {
  return useQuery<Awaited<ReturnType<typeof api.getCapabilities>>, NexusError>({
    queryKey: qk.capabilities(providerId, path ?? ""),
    queryFn: () => api.getCapabilities(providerId, path!),
    enabled: !!path,
    staleTime: 30_000,
    retry: false,
  });
}

export function useBookmarks() {
  return useQuery({ queryKey: qk.bookmarks, queryFn: api.bookmarksList });
}

export function useArchives() {
  return useQuery({ queryKey: qk.archives, queryFn: api.archivesList });
}

export function useConnections() {
  // Polled so a connection dropped by the server shows as disconnected.
  return useQuery({ queryKey: qk.connections, queryFn: api.connectionsList, refetchInterval: 10_000 });
}

export function useCloudServices() {
  return useQuery({ queryKey: qk.cloudServices, queryFn: api.cloudServices, staleTime: Infinity });
}
