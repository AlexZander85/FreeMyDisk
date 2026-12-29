import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { recommendations, type WindowsAudit } from "@/components/cleanup/recommendations";
import { RecommendationCenter } from "@/components/cleanup/RecommendationCenter";
import type { Review } from "@/components/cleanup/SpaceReviewView";
import type { ProfileAudit } from "@/components/cleanup/profileAudit";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core",()=>({invoke:(...args:unknown[])=>invoke(...args)}));
vi.mock("@/components/shared/LiveScanProgressWidget",()=>({LiveScanProgressWidget:()=>null}));

const loc = {path:"C:\\Windows\\Temp",kind:"system_temp",bytes:300,files:2,older21:50,inactive_days:21,errors:0,skipped:0};
const win:WindowsAudit = {
  elevated:false,
  locations:[loc,{...loc,path:"C:\\Windows\\Installer",kind:"installer",inactive_days:400},
    {...loc,path:"C:\\Windows\\Minidump",kind:"dumps",bytes:0,errors:1}],
  recovery:{points:null,shadows:0,used:null,allocated:null},component_store:null,
  estimates:[
    {kind:"previous_installations",handler_name:"Previous Installations",status:"needs_admin",needs_admin:true,bytes:0},
    {kind:"delivery_optimization",handler_name:"Delivery Optimization",status:"ready",needs_admin:false,bytes:40},
  ],
  drivers:{supported:true,groups:[{original:"old.inf",provider:"Vendor",versions:[
    {published:"oem1.inf",version:"2",keep:true,in_use:false,size_bytes:40},
    {published:"oem2.inf",version:"1",keep:false,in_use:false,size_bytes:40}]}]},
  leftovers:["NVM","UchitopiaDot","OpenAI","Claude-Data","UnknownApp"].map(name=>({kind:"filesystem",path_or_key:"C:\\Local\\"+name,size_bytes:70})),
};
const list=(days=21)=>recommendations(win,[],null,days,false);
it("keeps app profiles, system stores and older drivers even with old timestamps",()=>{
  const rows=list();
  expect(rows.filter(r=>r.source==="apps" && r.risk==="hold")).toHaveLength(4);
  expect(rows.find(r=>r.path?.endsWith("UnknownApp"))?.risk).toBe("unknown");
  expect(rows.find(r=>r.path?.endsWith("Installer"))?.risk).toBe("hold");
  expect(rows.filter(r=>r.source==="drivers").map(r=>r.risk)).toEqual(["hold"]);
  expect(rows.find(r=>r.path?.endsWith("Minidump"))?.bytes).toBeNull();
  expect(rows.find(r=>r.path===loc.path)?.risk).toBe("review");
  expect(list(30).find(r=>r.path===loc.path)?.risk).toBe("recent");
  expect(rows.find(r=>r.title==="Delivery Optimization")?.risk).toBe("managed");
  expect(rows.find(r=>r.title==="Previous Windows")?.bytes).toBeNull();
});

it("uses the most restrictive evidence for overlapping paths and never recommends a worktree",()=>{
  const day=86400;
  const profile:ProfileAudit={
    captured_at:90*day,profiles:{},errors:0,skipped:0,history_saved:true,comparison_limited:false,manifests:0,pin_errors:0,matches:[],
    items:[{kind:"web_cache",profile:"main",path:"C:\\app\\Cache",bytes:300,files:1,created:day,modified:day,
      older14:300,older21:300,previous_at:60*day,previous_bytes:300,stable_since:50*day,signals:[]}],
  };
  const row = {kind:"cache",path:"c:/app/cache",bytes:300,build_bytes:0,inactive_days:50,signals:["running"],branch:null};
  const drive:Review={items:[row,{...row,path:"G:\\worktree",kind:"worktree",signals:[]}],largest:[],root:"G:\\",logical_bytes:600,files:2,skipped_links:0,unreadable:0,omitted:0};
  expect(recommendations(null,[],profile,21,false)[0].risk).toBe("managed");
  const merged = recommendations(null,[drive],profile,21,false);
  expect(merged.map(r=>r.risk)).toEqual(["hold","hold"]);
  expect(merged[0].reason).toMatch(/Running executable/);
  expect(recommendations(null,[],null,21,true)).toEqual([]);
});

it("shows inaccessible system checks distinctly, filters results and retains the last scan on errors",async()=>{
  invoke.mockResolvedValueOnce(win).mockRejectedValueOnce(new Error("probe unavailable"));
  const open=vi.fn();
  render(<RecommendationCenter open={open}/>);
  const scan=screen.getByRole("button",{name:"Review Windows"});
  fireEvent.click(scan);
  expect(await screen.findByText("Restore points · Unavailable")).toBeVisible();
  expect(screen.getByText("Shadow copies · 0")).toBeVisible();
  expect(screen.getByText(/DISM analysis requires administrator/)).toBeVisible();
  expect(screen.getByText("Estimate · 40 B")).toBeVisible();
  expect(screen.getByText("Estimate · Unavailable")).toBeVisible();
  expect(screen.queryByRole("button",{name:/delete|remove|purge|clean now/i})).toBeNull();
  fireEvent.change(screen.getByRole("combobox",{name:"Source"}),{target:{value:"drivers"}});
  expect(screen.queryByText(loc.path)).toBeNull();
  expect(screen.getByText(/old.inf · oem2.inf/)).toBeVisible();
  fireEvent.click(scan);
  await waitFor(()=>expect(screen.getByRole("alert")).toHaveTextContent("probe unavailable"));
  expect(screen.getByText(/old.inf · oem2.inf/)).toBeVisible();
  fireEvent.click(screen.getByRole("button",{name:"Open Space review"}));
  expect(open).toHaveBeenCalledWith("review");
  expect(invoke.mock.calls.map(call=>call[0])).toEqual(["scan_windows_audit","scan_windows_audit"]);
});

it("checks one recommendation at the chosen threshold and hides stale evidence on filter changes",async()=>{
  invoke.mockReset().mockResolvedValueOnce(win).mockResolvedValueOnce({
    bytes:300,files:2,newest:86400,recent_files:0,recent_bytes:0,errors:0,skipped:0,sampled:2,
    signals:["busy"],owners:["build.exe"],checked_at:100*86400,git:null,
  });
  render(<RecommendationCenter open={vi.fn()} />);
  fireEvent.click(screen.getByRole("button",{name:"Review Windows"}));
  await waitFor(()=>expect(screen.getByRole("button",{name:"Review Windows"})).toBeEnabled());
  const search=screen.getByPlaceholderText("Path, app or reason");
  fireEvent.change(search,{target:{value:loc.path}});
  fireEvent.change(screen.getByRole("combobox",{name:"Age threshold"}),{target:{value:"14"}});
  fireEvent.click(screen.getByRole("button",{name:"Check before removal"}));
  expect(await screen.findByText("No. Keep this item")).toBeVisible();
  expect(screen.getByText(/build.exe/)).toBeVisible();
  expect(invoke).toHaveBeenLastCalledWith("inspect_recommendation",{path:loc.path,source:"windows",days:14});
  fireEvent.change(search,{target:{value:""}});
  expect(screen.queryByText(/build.exe/)).toBeNull();
  expect(invoke).toHaveBeenCalledTimes(2);
});
