import { useEffect } from "react";
import { emit } from "@tauri-apps/api/event";

const idleDelay = 10_000;
const activity = ["focus", "pointermove", "pointerdown", "keydown", "wheel"];

export function useDashboardIdle(busy: boolean) {
  useEffect(() => {
    if (busy) return;
    let idle = false;
    let lastInput = performance.now();
    const setIdle = (next: boolean) => {
      if (idle === next) return;
      idle = next;
      void emit("diskspace-dashboard-idle", next).catch((error) => {
        console.warn("Cannot update dashboard activity", error);
      });
    };
    const check = () => {
      const remaining = idleDelay - (performance.now() - lastInput);
      if (remaining > 0) timer = window.setTimeout(check, remaining);
      else setIdle(true);
    };
    let timer = window.setTimeout(check, idleDelay);
    const wake = () => {
      lastInput = performance.now();
      if (!idle) return;
      setIdle(false);
      timer = window.setTimeout(check, idleDelay);
    };
    for (const name of activity) window.addEventListener(name, wake, { passive: true });
    return () => {
      window.clearTimeout(timer);
      for (const name of activity) window.removeEventListener(name, wake);
      setIdle(false);
    };
  }, [busy]);
}
