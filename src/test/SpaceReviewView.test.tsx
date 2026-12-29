import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { SpaceReviewView } from "@/components/cleanup/SpaceReviewView";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock("@/components/shared/LiveScanProgressWidget", () => ({ LiveScanProgressWidget: () => null }));
vi.mock("@/components/cleanup/ProjectArtifactsView", () => ({
  ProjectArtifactsView: ({ initialDrive }: { initialDrive: string }) => <p>Artifacts for {initialDrive}</p>,
}));

it("reviews a drive, separates worktree evidence from removal and keeps OS estimates explicit", async () => {
  const tree = { path: "G:\\wt\\demo", kind: "worktree", bytes: 200, build_bytes: 30, inactive_days: 45,
    branch: "task", signals: ["env"] };
  invoke.mockImplementation(async (name) => {
    if (name === "get_storage_volumes") return [{ mount_point: "G:\\", total_bytes: 1000, available_bytes: 200 }];
    if (name === "scan_space_review") return {
      root: "G:\\", files: 3, largest: [], items: [tree, { ...tree, path: "G:\\busy", branch: "busy", inactive_days: 1, signals: ["locked"] }],
      logical_bytes: 400, unreadable: 2, skipped_links: 1, omitted: 0,
    };
    if (name === "scan_volume_caches") return [{ handler_name: "Previous Installations", status: "needs_admin", needs_admin: true, bytes: 0 }];
    if (name === "check_reviewed_worktree") return { changed: 1, unlisted: 3, absent: 0, skipped: 1, locked: false,
      branch_facts: { staged: true, local_only: 2, base: "refs/heads/main", merged: false } };
    throw new Error("Unexpected operation " + name);
  });
  render(<SpaceReviewView onRules={vi.fn()} />);
  fireEvent.click(await screen.findByRole("button", { name: "Review G:\\" }));
  await screen.findByText("G:\\busy");
  expect(screen.getAllByRole("button", { name: "Review artifacts" })).toHaveLength(1);
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "30" } });
  expect(screen.queryByText("G:\\busy")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Compare Git index" }));
  await screen.findByText(/Outside index, including ignored 3/);
  expect(screen.getByText(/Staged changes · yes/)).toBeVisible();
  expect(screen.getByText(/outside known remote branches · 2/)).toBeVisible();
  expect(screen.getByText(/refs\/heads\/main · no/)).toBeVisible();
  expect(invoke).toHaveBeenCalledWith("check_reviewed_worktree", { path: tree.path });
  expect(screen.queryByRole("button", { name: /remove|delete|trash/i })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Windows cleanup estimates" }));
  await screen.findByText("Administrator required");
  fireEvent.change(screen.getByPlaceholderText(/Folder instead of drive/), { target: { value: "G:\\wt" } });
  fireEvent.click(screen.getByRole("button", { name: "Review folder" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("scan_space_review", { root: "G:\\wt" }));
  await waitFor(() => expect(screen.getByRole("button", { name: "Review artifacts" })).toBeEnabled());
  fireEvent.click(screen.getByRole("button", { name: "Review artifacts" }));
  expect(screen.getByText("Artifacts for G:\\wt\\demo")).toBeInTheDocument();
});

it("shows measured drive changes and labels newly observed entries separately", async () => {
  const path = "E:\\agent\\node_modules";
  invoke.mockImplementation(async (name) => {
    if (name === "get_storage_volumes") return [{ mount_point: "E:\\", total_bytes: 1000, available_bytes: 200 }];
    if (name === "scan_space_review") return {
      root: "E:\\", files: 3, largest: [], logical_bytes: 400, unreadable: 0, skipped_links: 0, omitted: 0,
      items: [
        { path, kind: "build", bytes: 250, build_bytes: 250, inactive_days: 45, branch: null, signals: ["node_build", "running", "compressed"] },
        { path: "E:\\cache\\uv", kind: "dev", bytes: 80, inactive_days: 25, signals: ["python_cache", "configured"] },
        ...["a", "b", "c"].map((dir, i) => ({ path: "E:\\" + dir + "\\weights.gguf", kind: "model_file", bytes: i === 2 ? 500 : 300, inactive_days: 30, signals: [] })),
      ],
      trends: { captured: 9000000, free: 200, days_left: 3.4, windows: [
        { days: 0, since: 8900000, used_delta: 75, changes: [{ path, bytes: 250, delta: 25, growing: true }] },
        { days: 7, since: 8300000, used_delta: -10, changes: [{ path, bytes: 250, delta: null, growing: false }] },
      ] },
    };
    throw new Error(name);
  });
  render(<SpaceReviewView onRules={vi.fn()} />);
  fireEvent.click(await screen.findByRole("button", { name: "Review E:\\" }));
  expect(await screen.findByText(/Growing again · \+25 B/)).toBeVisible();
  expect(screen.getByText(/about 4 days/)).toBeVisible();
  expect(screen.getByRole("button", {name:"30 days"})).toBeDisabled();
  fireEvent.click(screen.getByRole("button", { name:"7 days" }));
  expect(screen.getByText(/New to comparison · 250 B/)).toBeVisible();
  expect(screen.getByText("−10 B")).toBeVisible();
  expect(screen.getAllByText("Name and size matches in reports · 1")).toHaveLength(2);
  expect(screen.getByText("Includes NTFS compressed files")).toBeVisible();
  expect(screen.getByText("Configured in environment")).toBeVisible();
  expect(screen.queryByRole("button", {name:"Review artifacts"})).toBeNull();
  fireEvent.change(screen.getByPlaceholderText(/Path, branch/),{target:{value:"Node.js"}});
  expect(screen.getByText("Running executable in folder")).toBeVisible();
});
