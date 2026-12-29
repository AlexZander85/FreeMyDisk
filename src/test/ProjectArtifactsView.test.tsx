import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { ProjectArtifactsView } from "@/components/cleanup/ProjectArtifactsView";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock("@/components/shared/LiveScanProgressWidget", () => ({ LiveScanProgressWidget: () => null }));

it("finds a mixed project by its secondary type and excludes hidden projects from cleanup", async () => {
  const project = (name: string, types: string[]) => ({
    project_root: name, project_name: name, project_type: "project_node", additional_types: types,
    total_reclaimable_bytes: 2048, last_modified_days_ago: 40,
    artifacts: [{
      path: name + "/dist", relative_path: "dist", size_bytes: 2048, selected: true,
      category: "build_output", item_count: 1, verified_rebuildable: true, staleness_days: 40,
    }],
  });
  invoke.mockImplementation(async (cmd) => {
    if (cmd === "scan_project_artifacts") return {
      projects: [project("mixed", ["project_rust"]), project("other", [])],
      total_projects: 2, total_artifacts: 2, total_reclaimable_bytes: 4096, scan_duration_ms: 10,
    };
    if (cmd === "clean_project_artifacts") return { results: [], failed_items: 0, successful_items: 0 };
    return [];
  });
  render(<ProjectArtifactsView />);
  fireEvent.change(screen.getByRole("textbox"), { target: { value: " D:\\Projects " } });
  fireEvent.change(screen.getByRole("combobox"), { target: { value: String(1 / 1024) } });
  fireEvent.click(screen.getByRole("button", { name: "Scan Projects" }));
  fireEvent.click(await screen.findByRole("button", { name: "RUST" }));
  expect(invoke).toHaveBeenCalledWith("scan_project_artifacts", { roots: ["D:\\Projects"], minSizeBytes: 1024 });
  expect(screen.getByText("NODE · RUST")).toBeInTheDocument();
  expect(screen.queryByText("other")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /Clean Selected \(1\)/ }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("clean_project_artifacts", { artifactPaths: ["mixed/dist"] }));
});
