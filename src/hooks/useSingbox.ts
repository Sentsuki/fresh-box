import { useCallback } from "react";
import { startSingbox, stopSingbox } from "../services/api";
import { getErrorMessage } from "../services/tauri";
import { useSettingsStore } from "../stores/settingsStore";
import { useSingboxStore } from "../stores/singboxStore";
import { useToast } from "./useToast";

/**
 * `isRunning`, the connections/traffic/memory/logs streams, the "stopped
 * unexpectedly" case, and the success/OS-notification pair for every
 * running-state transition (not just ones fresh-box itself asked for) are
 * all handled centrally by `useDaemonConnectionListener` reacting to the
 * daemon's own `daemon-state-changed` events — see its doc comment. This
 * hook is left with just: fire the RPC, and surface an immediate error if
 * it fails outright (a timeout, the daemon rejecting the request, ...).
 */
export function useSingbox() {
  const { error: toastError, info: toastInfo } = useToast();

  /**
   * 启动 sing-box。
   *
   * `reload: true` 表示「实例已经在跑，要换配置」—— daemon 的 `StartService`
   * 本身就是 `StartOrReloadService`，所以这两件事是同一个调用，不需要先停
   * （审计项 H-02）。区别只在于要不要跳过「已经在跑就别重复点」的防抖。
   *
   * 启动要几秒，期间用户可能又选了别的配置。那次点击会被 `pendingOperation`
   * 挡住，所以由这里收尾：做完再看一眼选中的还是不是刚启动的那份。
   */
  const startService = useCallback(
    async (options?: { reload?: boolean }) => {
      const singbox = useSingboxStore.getState();
      const selectedId = () =>
        useSettingsStore.getState().settings.profiles.selected_profile_id;
      let profileId = selectedId();
      const reload = options?.reload ?? false;

      if (singbox.pendingOperation || !profileId) return;
      if (singbox.isRunning && !reload) return;

      singbox.setPending(true);
      try {
        toastInfo(reload ? "Reloading sing-box…" : "Starting sing-box...");
        for (;;) {
          try {
            await startSingbox(profileId);
          } catch (err) {
            toastError(`Error starting sing-box: ${getErrorMessage(err)}`);
          }
          const latest = selectedId();
          if (!latest || latest === profileId) break;
          profileId = latest;
          toastInfo("Applying the new config…");
        }
      } finally {
        singbox.setPending(false);
      }
    },
    [toastError, toastInfo],
  );

  const stopService = useCallback(async () => {
    const singbox = useSingboxStore.getState();

    if (!singbox.isRunning || singbox.pendingOperation) return;

    singbox.setPending(true);
    try {
      toastInfo("Stopping sing-box...");
      await stopSingbox();
    } catch (err) {
      toastError(`Error stopping sing-box: ${getErrorMessage(err)}`);
    } finally {
      singbox.setPending(false);
    }
  }, [toastError, toastInfo]);

  return { startService, stopService };
}
