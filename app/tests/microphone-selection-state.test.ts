import test from "node:test";
import assert from "node:assert/strict";
import {checkedMicrophoneSelectionStatus} from "../src/microphone-selection-state.ts";

const owner="735027d4-a03e-43d3-830a-21e767dfaf88";
const fallback=()=>({schemaVersion:1,ownerId:owner,revision:1,requestRevision:0,mode:"automatic",deviceUID:"built-in",source:"systemDefault",fallbackReason:"mon_direct_recording"});
test("automatic selection reports only the OS default input",()=>{
  assert.equal(checkedMicrophoneSelectionStatus(fallback(),owner).source,"systemDefault");
  for(const patch of [{source:"application",fallbackReason:null},{fallbackReason:"application_input_unavailable"},{fallbackReason:"application_input_ambiguous"},{fallbackReason:null}]){
    assert.throws(()=>checkedMicrophoneSelectionStatus({...fallback(),...patch},owner));
  }
});
test("microphone source status rejects stale ownership and fabricated sources",()=>{
  for(const [field,value] of [["ownerId","../other"],["revision",0],["source","other"],["fallbackReason","arbitrary"],["deviceUID","bad\nuid"],["requestRevision",-1]] as const){
    assert.throws(()=>checkedMicrophoneSelectionStatus({...fallback(),[field]:value},owner));
  }
  assert.throws(()=>checkedMicrophoneSelectionStatus({...fallback(),extra:true},owner));
});
test("a fixed-device switch can remain pending without claiming the old device is fixed",()=>{
  const pending=checkedMicrophoneSelectionStatus({...fallback(),mode:"fixed",source:"pending",fallbackReason:null,requestRevision:1},owner);
  assert.equal(pending.source,"pending");
});
