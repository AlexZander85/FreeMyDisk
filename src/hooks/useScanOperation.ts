import { useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useScanProgressStore } from "@/stores/scan-progress-store";

export function useScanOperation(kind: "large_files" | "duplicates" | "storage" | "heavy_folders" | "space_review" | "profile_audit" | "windows_audit") {
  const current = useRef(0);
  const [phase, setPhase] = useState<"idle" | "running" | "cancelling">("idle");

  const begin = () => {
    const id = ++current.current;
    useScanProgressStore.getState().resetProgress(kind);
    setPhase("running");
    return {
      isCurrent: () => current.current === id,
      finish: () => {
        if (current.current !== id) return;
        current.current++;
        setPhase("idle");
      },
    };
  };

  const cancel = async () => {
    const id = current.current;
    setPhase("cancelling");
    try {
      const accepted = await invoke<boolean>("cancel_active_scan", { kind });
      if (!accepted && id === current.current) setPhase("running");
    } catch (error) {
      if (id === current.current) setPhase("running");
      console.error("Failed to cancel scan:", error);
    }
  };

  return { begin, scanning: phase !== "idle", cancel: phase === "running" ? cancel : undefined };
}
