import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { ProfileAuditView } from "@/components/cleanup/ProfileAuditView";
import { auditStatus, type Finding } from "@/components/cleanup/profileAudit";

const invoke=vi.fn();
vi.mock("@tauri-apps/api/core",()=>({invoke:(...args:unknown[])=>invoke(...args)}));
vi.mock("@/components/shared/LiveScanProgressWidget",()=>({LiveScanProgressWidget:()=>null}));
const day=86400;
const now=100*day;
const sample:Finding={
  kind:"web_cache",profile:"main",path:"C:\\App\\Code Cache",bytes:4096,files:1,created:day,
  modified:now-14*day,older14:4096,older21:0,previous_at:null,previous_bytes:null,stable_since:now,signals:[],
};

it("distinguishes old dates from measured inactivity at 14 and 21 days",()=>{
  expect(auditStatus(sample,now,14)).toBe("observe");
  expect(auditStatus(sample,now,21)).toBe("recent");
  expect(auditStatus({...sample,created:now-14*day+1},now,14)).toBe("recent");
  const stable={...sample,modified:day,previous_at:now-day,stable_since:now-21*day};
  expect(auditStatus(stable,now,21)).toBe("stable");
  expect(auditStatus({...stable,signals:["changed"]},now,21)).toBe("active");
  expect(auditStatus({...stable,signals:["linked"]},now,21)).toBe("incomplete");
  expect(auditStatus({...stable,kind:"rust",signals:["project_pin"]},now,21)).toBe("protected");
  expect(auditStatus({...stable,kind:"installer",signals:["update_state"]},now,21)).toBe("active");
  expect(auditStatus({...stable,kind:"docker"},now,21)).toBe("protected");
});

it("shows independent profile totals, log growth and potential matches without cleanup",async()=>{
  invoke.mockResolvedValue({
    captured_at:now,profiles:{main:{bytes:4096,files:1,areas:{App:4096}}, "CodexProfiles/a":{bytes:2048,files:1,areas:{Dot:2048}}},
    docker_wsl:[{base:"D:\\Docker\\main",nearby_disk:"D:\\Docker\\disk\\docker_data.vhdx",bytes:16384}],
    items:[sample,{...sample,kind:"docker",path:"C:\\Docker\\disk\\docker_data.vhdx",bytes:2048},
      {...sample,kind:"logs",profile:"CodexProfiles/a",path:"log-path",bytes:2048,previous_at:now-day,
      previous_bytes:1024,signals:["changed"]}],
    matches:[{first:"cache-one",second:"cache-two",files:2,bytes:42}],manifests:2,pin_errors:0,
    errors:0,skipped:1,comparison_limited:false,history_saved:true,
  });
  render(<ProfileAuditView />);
  fireEvent.change(screen.getByPlaceholderText(/Optional project/),{target:{value:" D:\\My Projects ; G:\\work; G:\\work "}});
  fireEvent.click(screen.getByRole("button",{name:"Audit profiles"}));
  await screen.findByText("6.00 KiB");
  expect(invoke).toHaveBeenCalledWith("scan_profile_audit",{projects:["D:\\My Projects","G:\\work"]});
  expect(screen.getByText("Old timestamps")).toBeVisible();
  expect(screen.getByText(/Docker registration in WSL/)).toBeVisible();
  expect(screen.getByText(/Near registration/)).toHaveTextContent("16.00 KiB");
  expect(screen.getByText(/mounted disk was not verified/)).toBeVisible();
  expect(screen.getAllByText("+1.00 KiB")).toHaveLength(2);
  fireEvent.click(screen.getByText(/Compare npm/));
  expect(screen.getByText(/cache-one/)).toBeVisible();
  fireEvent.click(screen.getByRole("button",{name:/Growth/}));
  expect(screen.getByText("log-path")).toBeVisible();
  expect(screen.queryByText("Application cache")).toBeNull();
  expect(screen.queryByRole("button",{name:/clean|uninstall|delete|trash/i})).toBeNull();
  expect(invoke).toHaveBeenCalledTimes(1);
});
