import { act, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { DashboardPage } from "@/pages/DashboardPage";
import { useDashboardIdle } from "@/hooks/useDashboardIdle";
import { emit } from "@tauri-apps/api/event";
import { useCleanupScanStore } from "@/stores/cleanup-scan-store";

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
  emit: vi.fn().mockResolvedValue(undefined),
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (command: string) => {
    if (command === "get_storage_volumes") {
      return [{ volume_name: "Data", mount_point: "D:\\", total_bytes: 4096, available_bytes: 2048 }];
    }
    return new Promise(() => {});
  }),
}));

it("shows the drive while startup entries and recycle bin queries are pending", async () => {
  render(<DashboardPage onNavigate={vi.fn()} />);
  expect(await screen.findByText("Data (D:)")).toBeInTheDocument();
});

afterEach(() => {
  vi.useRealTimers();
  vi.clearAllMocks();
});

it("waits for the first dashboard frame and cancels pending work on navigation", async () => {
  vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame"] });
  const scan = vi.spyOn(useCleanupScanStore.getState(), "scan").mockReturnValue(new Promise(() => {}));
  const nextFrame = () => act(async () => { vi.advanceTimersToNextFrame(); });
  const first = render(<DashboardPage onNavigate={vi.fn()} />);
  await nextFrame();
  expect(scan).not.toHaveBeenCalled();
  first.unmount();
  await nextFrame();
  expect(scan).not.toHaveBeenCalled();
  render(<DashboardPage onNavigate={vi.fn()} />);
  await nextFrame();
  await nextFrame();
  expect(scan).toHaveBeenCalledTimes(1);
  scan.mockRestore();
});

it("requests low memory only after inactivity and restores it on input, work or navigation", () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  const { rerender, unmount } = renderHook((busy: boolean) => useDashboardIdle(busy), { initialProps: false });
  const advance = (ms: number) => act(() => { vi.advanceTimersByTime(ms); });
  advance(9500);
  fireEvent.pointerMove(window);
  advance(9999);
  expect(emit).not.toHaveBeenCalled();
  advance(1);
  expect(emit).toHaveBeenCalledWith("diskspace-dashboard-idle", true);
  fireEvent.keyDown(window);
  fireEvent.pointerDown(window);
  expect(emit).toHaveBeenCalledTimes(2);
  expect(emit).toHaveBeenLastCalledWith("diskspace-dashboard-idle", false);
  advance(10000);
  rerender(true);
  advance(30000);
  expect(emit).toHaveBeenCalledTimes(4);
  expect(emit).toHaveBeenLastCalledWith("diskspace-dashboard-idle", false);
  rerender(false);
  advance(10000);
  unmount();
  advance(20000);
  expect(emit).toHaveBeenCalledTimes(6);
  expect(emit).toHaveBeenLastCalledWith("diskspace-dashboard-idle", false);
});
