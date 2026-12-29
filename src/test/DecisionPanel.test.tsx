import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { DecisionPanel } from "@/components/cleanup/DecisionPanel";
import { decide, inspect, type Evidence } from "@/components/cleanup/decision";
import type { Advice } from "@/components/cleanup/recommendations";

const invoke=vi.fn();
vi.mock("@tauri-apps/api/core",()=>({invoke:(...args:unknown[])=>invoke(...args)}));
vi.mock("@/components/shared/LiveScanProgressWidget",()=>({LiveScanProgressWidget:()=>null}));
beforeEach(()=>invoke.mockReset());
const day=86400;
const item:Advice={title:"Cache",source:"profiles",risk:"managed",path:"C:\\app\\Cache",cache:true,bytes:250,reason:"",next:""};
const base:Evidence={checked_at:100*day,newest:79*day,files:2,bytes:250,recent_bytes:0,recent_files:0,errors:0,skipped:0,sampled:2,signals:[],owners:[],git:null};

it("only offers managed cleanup for an eligible cache without conflicting evidence",()=>{
  const verdict=(patch:Partial<Evidence>)=>decide(item,{...base,...patch},21,false).verdict;
  expect(verdict({})).toBe("managed");
  expect(verdict({newest:79*day+1})).toBe("wait");
  expect(verdict({recent_files:1,recent_bytes:0})).toBe("wait");
  for(const patch of [{errors:1},{skipped:1},{sampled:0},{files:0},{bytes:251},{signals:["new_signal"]},{signals:["different"]},{signals:["lock_unknown"]},{signals:["limit"]},{signals:["shared"]}]){
    expect(verdict(patch)).toBe("unknown");
  }
  for(const signal of ["busy","local","repo","manifest","running","tracked","protected","updating","state"]){
    expect(verdict({signals:["cache_tag",signal]})).toBe("keep");
  }
  expect(verdict({signals:["changing"]})).toBe("wait");
  expect(decide({...item,risk:"hold"},base,21,false).verdict).toBe("keep");
  expect(decide({...item,risk:"review"},base,21,false).verdict).toBe("manual");
  expect(decide({...item,risk:"review",cache:false},{...base,signals:["cache_tag"]},21,false).verdict).toBe("manual");
  expect(decide({...item,risk:"review"},{...base,git:{absent:0,changed:0,unlisted:0,skipped:0,locked:false,branch_facts:null}},21,false).verdict).toBe("keep");
});

it("refreshes OS handlers and driver identity and never offers OS rollback removal",async()=>{
  const os:Advice={...item,path:undefined,source:"windows",handler:"update_cleanup"};
  invoke.mockResolvedValueOnce([{kind:"update_cleanup",status:"needs_admin",bytes:0}])
    .mockResolvedValueOnce([{kind:"update_cleanup",status:"ready",bytes:333}])
    .mockResolvedValueOnce([{kind:"previous_installations",status:"ready",bytes:444}])
    .mockResolvedValueOnce({supported:true,groups:[{original:"x",versions:[{published:"oem1.inf",version:"2"}]}]});
  expect((await inspect(os,21,false)).verdict).toBe("unknown");
  expect((await inspect(os,21,false)).verdict).toBe("managed");
  expect((await inspect({...os,handler:"previous_installations"},21,false)).verdict).toBe("keep");
  expect((await inspect({...os,handler:undefined,driver:{original:"x",published:"oem1.inf",version:"1"}},21,false)).verdict).toBe("unknown");
  expect(invoke.mock.calls.map(c=>c[0])).toEqual(["scan_volume_caches","scan_volume_caches","scan_volume_caches","scan_superseded_drivers"]);
});

it("refreshes the selected object only and drops an earlier result if rechecking fails",async()=>{
  invoke.mockResolvedValueOnce({...base,signals:["busy"],owners:["editor.exe"],examples:{busy:"profile/LOCK"}}).mockRejectedValueOnce(new Error("missing"));
  render(<DecisionPanel row={item} days={21} ru close={vi.fn()}/>);
  expect(await screen.findByText("Нет. Сохраните объект")).toBeVisible();
  expect(screen.getByText(/editor.exe/)).toBeVisible();
  expect(screen.getByText(/profile\/LOCK/)).toBeVisible();
  expect(invoke).toHaveBeenCalledWith("inspect_recommendation",{source:"profiles",path:item.path,days:21});
  fireEvent.click(screen.getByRole("button",{name:"Проверить повторно"}));
  expect(await screen.findByRole("alert")).toHaveTextContent("Не удаляйте");
  expect(screen.queryByText(/editor.exe/)).toBeNull();
});
it("cancels an in-flight file check on close",async()=>{
  invoke.mockImplementationOnce(()=>new Promise(()=>{})).mockResolvedValueOnce(true);
  const view=render(<DecisionPanel row={item} days={14} ru close={vi.fn()}/>);
  await waitFor(()=>expect(invoke).toHaveBeenCalledTimes(1));
  view.unmount();
  expect(invoke).toHaveBeenLastCalledWith("cancel_active_scan",{kind:"recommendation"});
});
