import { useSyncExternalStore } from "react";

export type AdminAuthStatus = {
  checked: boolean;
  required: boolean;
  authenticated: boolean;
  busy: boolean;
  error: string | null;
};

const API_ROOT = "/__byok-api__/api";

const packagedDesktop = typeof window !== "undefined" && (
  "__TAURI_INTERNALS__" in window
  || window.location.protocol === "tauri:"
  || window.location.hostname === "tauri.localhost"
);

let state: AdminAuthStatus = packagedDesktop
  ? { checked: true, required: false, authenticated: true, busy: false, error: null }
  : { checked: false, required: false, authenticated: false, busy: false, error: null };

const listeners = new Set<() => void>();

function update(patch: Partial<AdminAuthStatus>) {
  state = { ...state, ...patch };
  listeners.forEach((listener) => listener());
}

export const adminAuthStore = {
  subscribe(listener: () => void) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  getSnapshot: () => state,

  async check(): Promise<boolean> {
    if (packagedDesktop) return true;
    update({ busy: true, error: null });
    try {
      const response = await fetch(`${API_ROOT}/auth/status`, { credentials: "same-origin" });
      if (!response.ok) {
        update({ checked: true, required: false, authenticated: true });
        return true;
      }
      const data = (await response.json()) as { required?: boolean; authenticated?: boolean };
      const required = Boolean(data.required);
      const authenticated = !required || Boolean(data.authenticated);
      update({ checked: true, required, authenticated, error: null });
      return authenticated;
    } catch {
      update({ checked: true, required: false, authenticated: true });
      return true;
    } finally {
      update({ busy: false });
    }
  },

  async login(token: string): Promise<boolean> {
    update({ busy: true, error: null });
    try {
      const response = await fetch(`${API_ROOT}/auth/login`, {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ token }),
      });
      if (!response.ok) {
        let message = t("Invalid access token");
        try {
          const parsed = (await response.json()) as { message?: unknown };
          if (typeof parsed.message === "string" && parsed.message) message = parsed.message;
        } catch {
          // Keep default error text when the response is not JSON.
        }
        update({ required: true, authenticated: false, error: message });
        return false;
      }
      update({ checked: true, required: true, authenticated: true, error: null });
      return true;
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
      return false;
    } finally {
      update({ busy: false });
    }
  },

  async logout(): Promise<void> {
    if (packagedDesktop) return;
    try {
      await fetch(`${API_ROOT}/auth/logout`, { method: "POST", credentials: "same-origin" });
    } finally {
      update({ checked: true, required: true, authenticated: false, error: null });
    }
  },

  markUnauthenticated() {
    if (packagedDesktop) return;
    if (state.checked && state.authenticated) {
      update({ required: true, authenticated: false, error: null });
    }
  },
};

export function useAdminAuth() {
  return useSyncExternalStore(adminAuthStore.subscribe, adminAuthStore.getSnapshot);
}
