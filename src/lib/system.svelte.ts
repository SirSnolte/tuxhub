// Systems, shipped with tuxhub: whether it is ready, for the System page and
// the System tab of the settings. tuxhub sets it up at every start and
// reports the outcome as `system-status`.
import { listen } from "@tauri-apps/api/event";
import { api, type SystemStatus } from "./api";

export const SYSTEM_ID = "systems";

export const system = $state<{ status: SystemStatus | null }>({ status: null });

/** Loads the state and follows its changes; returns the function that stops. */
export function followSystem(): () => void {
  api
    .systemStatus()
    .then((s) => (system.status = s))
    .catch(() => {});
  const stop = listen<SystemStatus>("system-status", ({ payload }) => (system.status = payload));
  return () => {
    stop.then((f) => f());
  };
}
