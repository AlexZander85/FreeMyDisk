import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { PackageDuplicatesView } from "@/components/storage/PackageDuplicatesView";
import { useToastStore } from "@/stores/toast-store";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
}));
vi.mock("@/components/shared/LiveScanProgressWidget", () => ({
  LiveScanProgressWidget: () => null,
}));

it("only offers approved paths and reports refused package cleanup", async () => {
  const report = {
    single_cache_groups: [{
      tool_id: "bun", tool_name: "Bun", wasted_bytes: 0,
      instances: [{ path: "profile/.bun/install/cache", size_bytes: 6291456, is_junction: false }],
    }],
    global_cache_groups: [{
      tool_id: "cargo",
      tool_name: "Cargo",
      wasted_bytes: 0,
      instances: [{ path: "a/.cargo" }, { path: "b/.cargo" }],
    }],
    project_package_groups: [{
      key: "demo",
      display_name: "demo",
      copies: [{ path: "a/target" }, { path: "b/target" }],
    }],
    eligible_paths: ["b/target"],
  };
  invoke.mockResolvedValueOnce(report).mockResolvedValueOnce({
    cleaned_count: 0, skipped_count: 1, freed_bytes: 0, errors: ["copy changed"],
  }).mockResolvedValueOnce(report);
  useToastStore.getState().clearToasts();
  render(<PackageDuplicatesView volumes={[]} />);
  fireEvent.click(screen.getByRole("button", { name: "Scan Package Duplicates" }));
  fireEvent.click(await screen.findByText("Caches in one location (1)"));
  expect(screen.getByText("profile/.bun/install/cache")).toBeVisible();
  expect(screen.getByText("View only")).toBeInTheDocument();
  fireEvent.click(await screen.findByRole("checkbox"));
  fireEvent.click(screen.getByRole("button", { name: /Move selected copies/ }));
  await waitFor(() => expect(invoke).toHaveBeenCalledTimes(3));
  expect(invoke).toHaveBeenNthCalledWith(2, "clean_duplicate_package_paths", { paths: ["b/target"] });
  expect(useToastStore.getState().toasts).toMatchObject([
    { type: "error", message: expect.stringContaining("copy changed") },
  ]);
});
