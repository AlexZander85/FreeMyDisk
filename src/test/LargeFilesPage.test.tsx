import { describe, it, expect, vi } from "vitest";
import { act, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { useScanOperation } from "@/hooks/useScanOperation";
import { useSettingsStore } from "@/stores/settings-store";
import { LargeFilesPage } from "@/pages/LargeFilesPage";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn().mockResolvedValue([]),
}));
vi.mock("@tauri-apps/plugin-opener", () => ({
  revealItemInDir: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));

describe("LargeFilesPage", () => {
  it("waits for the scan to settle before reporting cancellation", async () => {
    let stop!: (reason: string) => void;
    const pending = new Promise<never>((_, reject) => { stop = reject; });
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "scan_large_files") return pending;
      if (cmd === "cancel_active_scan") return true;
      return [];
    });
    render(<LargeFilesPage initialDrive="D:\\" />);
    fireEvent.click(screen.getByRole("button", { name: "Scan" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel Scan" }));
    expect(invoke).toHaveBeenCalledWith("cancel_active_scan", { kind: "large_files" });
    expect(screen.getByRole("combobox")).toBeDisabled();
    expect(screen.queryByText(/scan (was )?cancelled/i)).toBeNull();
    await act(async () => stop("Operation cancelled by user"));
    expect(screen.getByText("Scan was cancelled by user.")).toBeInTheDocument();
    expect(screen.getByRole("combobox")).toBeEnabled();
  });

  it("ignores a previous scan and a late cancellation response", async () => {
    const { result } = renderHook(() => useScanOperation("storage"));
    let first!: ReturnType<typeof result.current.begin>;
    act(() => { first = result.current.begin(); });
    let reply!: (value: boolean) => void;
    vi.mocked(invoke).mockReturnValueOnce(new Promise<boolean>((resolve) => { reply = resolve; }));
    let pending!: Promise<void>;
    act(() => { pending = result.current.cancel!(); });
    act(() => { result.current.begin(); first.finish(); });
    await act(async () => { reply(true); await pending; });
    expect(first.isCurrent()).toBe(false);
    expect(result.current.scanning).toBe(true);
    expect(result.current.cancel).toBeDefined();
  });

  it("starts with the size threshold chosen in Settings", () => {
    useSettingsStore.setState({ largeFileThresholdMb: 1024 });
    render(<LargeFilesPage />);
    const select = screen.getByRole("combobox") as HTMLSelectElement;
    expect(select.value).toBe("1024");
  });
});
