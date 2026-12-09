import { useSyncExternalStore } from "react";
import { api, type RemoteSettings, type RemoteStatus } from "../api";

export type RemoteSnapshot = {
  status: RemoteStatus | null;
  loading: boolean;
  saving: boolean;
  minting: boolean;
  deviceBusyId: string | null;
  error: string | null;
};

let snapshot: RemoteSnapshot = {
  status: null,
  loading: false,
  saving: false,
  minting: false,
  deviceBusyId: null,
  error: null,
};

const listeners = new Set<() => void>();

function update(patch: Partial<RemoteSnapshot>) {
  snapshot = { ...snapshot, ...patch };
  listeners.forEach((listener) => listener());
}

function errorMessage(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

export const remoteStore = {
  subscribe(listener: () => void) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  getSnapshot: () => snapshot,

  async refresh(silent = false): Promise<RemoteStatus | null> {
    if (!silent) update({ loading: true, error: null });
    try {
      const status = await api.remoteStatus();
      update({ status, error: null });
      return status;
    } catch (cause) {
      update({ error: errorMessage(cause) });
      return null;
    } finally {
      if (!silent) update({ loading: false });
    }
  },

  async saveSettings(settings: RemoteSettings): Promise<RemoteStatus | null> {
    update({ saving: true, error: null });
    try {
      const status = await api.setRemoteSettings(settings);
      update({ status, error: null });
      return status;
    } catch (cause) {
      update({ error: errorMessage(cause) });
      return null;
    } finally {
      update({ saving: false });
    }
  },

  async mintPairCode(): Promise<boolean> {
    update({ minting: true, error: null });
    try {
      const pairing = await api.mintRemotePairCode();
      if (snapshot.status) {
        update({ status: { ...snapshot.status, pairing } });
      } else {
        await remoteStore.refresh(true);
      }
      return true;
    } catch (cause) {
      update({ error: errorMessage(cause) });
      return false;
    } finally {
      update({ minting: false });
    }
  },

  async revokeDevice(deviceId: string): Promise<boolean> {
    update({ deviceBusyId: deviceId, error: null });
    try {
      await api.revokeRemoteDevice(deviceId);
      await remoteStore.refresh(true);
      return true;
    } catch (cause) {
      update({ error: errorMessage(cause) });
      return false;
    } finally {
      update({ deviceBusyId: null });
    }
  },

  async approveDevice(deviceId: string): Promise<boolean> {
    update({ deviceBusyId: deviceId, error: null });
    try {
      await api.approveRemoteDevice(deviceId);
      await remoteStore.refresh(true);
      return true;
    } catch (cause) {
      update({ error: errorMessage(cause) });
      return false;
    } finally {
      update({ deviceBusyId: null });
    }
  },

  async rejectDevice(deviceId: string): Promise<boolean> {
    update({ deviceBusyId: deviceId, error: null });
    try {
      await api.rejectRemoteDevice(deviceId);
      await remoteStore.refresh(true);
      return true;
    } catch (cause) {
      update({ error: errorMessage(cause) });
      return false;
    } finally {
      update({ deviceBusyId: null });
    }
  },

  async openCursorAgentsWindow(): Promise<boolean> {
    update({ error: null });
    try {
      await api.openCursorAgentsWindow();
      return true;
    } catch (cause) {
      update({ error: errorMessage(cause) });
      return false;
    }
  },
};

export function useRemoteStore(): RemoteSnapshot {
  return useSyncExternalStore(remoteStore.subscribe, remoteStore.getSnapshot);
}
