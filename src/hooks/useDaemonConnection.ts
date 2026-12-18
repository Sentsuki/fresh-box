import { useEffect, useRef } from "react";
import { getDaemonState } from "../services/api";
import { refreshDaemonQueries } from "../services/queryClient";
import type { DaemonConnectionPhase } from "../types/daemon";
import { useSingboxStore } from "../stores/singboxStore";
import { isWindowVisible } from "./useWindowVisibility";
import { startAllStreams, stopAllStreams } from "./streamLifecycle";
import { useTauriEvent } from "./useTauriEvent";
import { useToast } from "./useToast";

type Toast = ReturnType<typeof useToast>;

/**
 * Reconciles one incoming `DaemonConnectionPhase` into the store and,
 * for a transition into/out of "running", the side effects that used to
 * live inline in `useSingbox.ts`'s `startService`/`stopService` and in the
 * old 5s "did it stop unexpectedly" polling loop — both gone now, because
 * this fires for *every* way the running state can change, not just the
 * ones fresh-box itself initiated (e.g. boxdd auto-resuming the last
 * config on its own after a reboot, another client stopping it, ...).
 *
 * `announce` is false only for the very first phase applied at mount (the
 * synchronous `getDaemonState()` snapshot) — otherwise every app launch
 * where sing-box happened to already be running would fire a "sing-box is
 * running" toast.
 *
 * OS notifications are deliberately NOT sent from here any more — they live
 * in Rust (`services::resident::spawn_notifier`). Closing the window
 * destroys the webview, so anything that must still fire with no window
 * open cannot live in the renderer: this file used to send them, which
 * meant a sing-box crash produced no notification at all once the window
 * was closed. What stays here is the in-window toast, which only makes
 * sense while a window exists.
 */
function applyPhase(
  phase: DaemonConnectionPhase,
  announce: boolean,
  toast: Toast,
) {
  const singbox = useSingboxStore.getState();
  const wasRunning = singbox.isRunning;
  const wasConnected = singbox.connectionPhase.phase === "connected";
  const running =
    phase.phase === "connected" && phase.status.state === "started";

  singbox.setConnectionPhase(phase);
  singbox.setRunning(running);

  if (phase.phase === "connected" && !wasConnected) refreshDaemonQueries();

  if (running === wasRunning) return;

  if (running) {
    // Mirrors `useWindowVisibilityListener`'s own hide/show handling —
    // skip starting streams for a hidden window; it picks them up itself
    // once the window becomes visible again while `isRunning` is true.
    if (isWindowVisible()) {
      startAllStreams();
    }
    if (announce) {
      toast.success("sing-box is running.");
    }
    return;
  }

  stopAllStreams(true);

  if (!announce) return;

  if (phase.phase === "connected" && phase.status.state === "fatal") {
    toast.error(
      "sing-box has stopped unexpectedly.",
      phase.status.errorMessage || undefined,
    );
  } else if (phase.phase === "connected") {
    // Idle/Starting/Stopping — a clean stop, whether we asked for it
    // (`stopService`) or something else did.
    toast.success("sing-box is stopped.");
  } else {
    // Dropped out of "connected" entirely — lost the daemon, not just the
    // sing-box instance (worker died, service restarted out from under
    // us, ...). The reconciliation loop is already retrying on its own.
    toast.error("Lost connection to sing-box-daemon.");
  }
}

/**
 * Registers once at the App root. Fetches the daemon connection's current
 * phase for the initial render, then subscribes to `daemon-state-changed`
 * for the rest of the app's lifetime — the single source of truth for "is
 * sing-box running", replacing the old scattered one-shot checks
 * (`initializeApp()`'s one-time `isSingboxRunning()` call, a window-focus
 * reconnect that never told the frontend anything, and a 5s polling loop
 * that only ran while already believed running). See
 * `services/singbox.rs`'s `spawn_reconciliation_loop` for the Rust-side
 * half of this — modeled on the official Electron client's
 * `DaemonState`/`state.ts`.
 */
export function useDaemonConnectionListener() {
  const toast = useToast();
  const receivedEventRef = useRef(false);

  useTauriEvent<DaemonConnectionPhase>("daemon-state-changed", (phase) => {
    receivedEventRef.current = true;
    applyPhase(phase, true, toast);
  });

  useEffect(() => {
    let cancelled = false;
    // A later event may well resolve before this initial snapshot does —
    // don't let a stale snapshot clobber it.
    void getDaemonState().then((phase) => {
      if (!cancelled && !receivedEventRef.current) {
        applyPhase(phase, false, toast);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [toast]);
}
