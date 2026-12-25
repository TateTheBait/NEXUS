import { create } from "zustand";
import type { ConnectionProfile, ConnectOutcome, HostKeyInfo, NexusError } from "../../types/nexus";

/** Answer to "do you trust this server key?" */
export type HostKeyAnswer = "trust" | "cancel";
/** Answer to the changed-key warning. */
export type ChangedKeyAnswer = "forget" | "cancel";

export interface SecretAnswer {
  secret: string;
  remember: boolean;
}

type Connected = Extract<ConnectOutcome, { status: "connected" }>;

export type ConnectionDialog =
  | { kind: "editor"; initial: ConnectionProfile | null; connectAfterSave: boolean }
  | { kind: "host_key"; key: HostKeyInfo; connectionName: string; resolve: (a: HostKeyAnswer) => void }
  | { kind: "host_key_changed"; key: HostKeyInfo; error: NexusError; connectionName: string; resolve: (a: ChangedKeyAnswer) => void }
  | { kind: "browser"; id: number; connectionName: string; protocol: string; rejected: boolean; resolve: (a: Connected | null) => void }
  | {
      kind: "secret";
      what: "password" | "passphrase" | "secret access key";
      rejected: boolean;
      connectionName: string;
      username: string;
      canRemember: boolean;
      resolve: (a: SecretAnswer | null) => void;
    };

interface Store {
  /** Stack: the editor can stay open under a host-key or password prompt. */
  stack: ConnectionDialog[];
  push: (d: ConnectionDialog) => void;
  pop: (d: ConnectionDialog) => void;
}

export const useConnectionDialogs = create<Store>()((set) => ({
  stack: [],
  push: (d) => set((s) => ({ stack: [...s.stack, d] })),
  pop: (d) => set((s) => ({ stack: s.stack.filter((x) => x !== d) })),
}));

const push = (d: ConnectionDialog) => useConnectionDialogs.getState().push(d);

export function openConnectionEditor(initial: ConnectionProfile | null = null) {
  push({ kind: "editor", initial, connectAfterSave: false });
}

export const askHostKey = (key: HostKeyInfo, connectionName: string) =>
  new Promise<HostKeyAnswer>((resolve) => push({ kind: "host_key", key, connectionName, resolve }));

export const askChangedKey = (key: HostKeyInfo, error: NexusError, connectionName: string) =>
  new Promise<ChangedKeyAnswer>((resolve) => push({ kind: "host_key_changed", key, error, connectionName, resolve }));

export const askSecret = (spec: Omit<Extract<ConnectionDialog, { kind: "secret" }>, "kind" | "resolve">) =>
  new Promise<SecretAnswer | null>((resolve) => push({ ...spec, kind: "secret", resolve }));

/** Sign in on the provider's page; null if the user cancelled. */
export const askBrowserSignIn = (c: { id: number; name: string; protocol: string }, rejected: boolean) =>
  new Promise<Connected | null>((resolve) => push({ kind: "browser", id: c.id, connectionName: c.name, protocol: c.protocol, rejected, resolve }));
