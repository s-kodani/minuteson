import test from "node:test";
import assert from "node:assert/strict";
import {pageVisible,runWhileVisible} from "../src/page-visibility.ts";
import {createInputLevelPoller,sameLevelDisplay,type LevelDisplay} from "../src/input-level-poller.ts";
import {RecoverableRead,sharedClock} from "../src/recoverable-read.ts";
import {InputLevelSession} from "../src/input-level-state.ts";

const id="735027d4-a03e-43d3-830a-21e767dfaf88";
const flush=async()=>{for(let i=0;i<4;i++)await Promise.resolve();};
// A stand-in for the page: only what the module touches.
function fakeDocument(){
  const listeners=new Set<()=>void>();
  const document={visibilityState:"visible" as "visible"|"hidden",
    addEventListener:(type:string,listener:()=>void)=>{if(type==="visibilitychange")listeners.add(listener);},
    removeEventListener:(type:string,listener:()=>void)=>{if(type==="visibilitychange")listeners.delete(listener);}};
  const change=(state:"visible"|"hidden")=>{document.visibilityState=state;for(const listener of [...listeners])listener();};
  (globalThis as unknown as {document:unknown}).document=document;
  return {document,change,listeners,restore:()=>{delete (globalThis as unknown as {document?:unknown}).document;}};
}

test("a page without a document counts as visible",()=>{
  assert.equal(pageVisible(),true);
  const events:string[]=[];
  const stop=runWhileVisible(()=>{events.push("start");return()=>events.push("stop");});
  stop();
  assert.deepEqual(events,["start","stop"]);
});

test("work runs only while the page is visible and restarts once on return",()=>{
  const page=fakeDocument();
  try{
    const events:string[]=[];
    const stop=runWhileVisible(()=>{events.push("start");return()=>events.push("stop");});
    assert.deepEqual(events,["start"]);
    page.change("hidden");page.change("hidden");
    assert.deepEqual(events,["start","stop"]);
    page.change("visible");page.change("visible");
    assert.deepEqual(events,["start","stop","start"]);
    page.change("hidden");stop();
    assert.deepEqual(events,["start","stop","start","stop"]);
    assert.equal(page.listeners.size,0,"the listener outlived the poller");
    // A page that starts hidden does nothing until it is shown.
    page.document.visibilityState="hidden";
    const hidden:string[]=[];
    const later=runWhileVisible(()=>{hidden.push("start");return()=>hidden.push("stop");});
    assert.deepEqual(hidden,[]);
    page.change("visible");
    assert.deepEqual(hidden,["start"]);
    later();
    assert.deepEqual(hidden,["start","stop"]);
  }finally{page.restore();}
});

const level=(revision:number,peak=1)=>({
  schemaVersion:2 as const,ownerId:id,revision,reportAgeMs:0,
  microphone:{state:"measured" as const,windowFrames:1024,ageMs:0,rms:.5,peak},
  system:{state:"waiting" as const,windowFrames:null,ageMs:null,rms:null,peak:null},
  waveform:null,
});

test("an unchanged revision is not redrawn, a new one and its going stale are",async()=>{
  let mono=1000;const wall=10000;const updates:LevelDisplay[]=[];let revision=1;
  const {tick,dispose}=createInputLevelPoller({owner:id,kind:"recording",mono:()=>mono,wall:()=>wall,
    invoke:()=>Promise.resolve(level(revision)),onUpdate:v=>updates.push(v)});
  await flush();tick();await flush();tick();
  const first=updates.length;
  assert.equal(updates.at(-1)?.revision,1);
  // The same publication read again, a little later: same screen, no update.
  for(let i=0;i<5;i++){mono+=100;tick();await flush();}
  assert.equal(updates.length,first);
  // A new publication changes it.
  revision=2;mono+=100;tick();await flush();tick();
  assert.equal(updates.at(-1)?.revision,2);
  const second=updates.length;
  // Not read for over a second: the reading goes stale and that is shown once.
  revision=2;mono+=1500;
  tick();
  assert.ok(updates.length>=second);
  assert.equal(updates.at(-1)?.microphone.state,"stale");
  const stale=updates.length;
  mono+=100;tick();
  assert.equal(updates.length,stale);
  dispose();
});

test("equal readings compare equal and any visible difference does not",()=>{
  const lane={firstBin:0,bins:[1,2,null]};
  const base:LevelDisplay={owner:id,revision:1,microphone:{state:"quiet"},system:{state:"waiting"},waveform:{headMs:750,microphone:lane,system:{firstBin:0,bins:[-1,-1,null]}}};
  const copy:LevelDisplay={...base,waveform:{headMs:750,microphone:{firstBin:0,bins:[1,2,null]},system:{firstBin:0,bins:[-1,-1,null]}}};
  assert.equal(sameLevelDisplay(base,copy),true);
  assert.equal(sameLevelDisplay(base,{...copy,revision:2}),false);
  assert.equal(sameLevelDisplay(base,{...copy,microphone:{state:"stale"}}),false);
  assert.equal(sameLevelDisplay(base,{...copy,waveform:null}),false);
  assert.equal(sameLevelDisplay(base,{...copy,waveform:{...copy.waveform!,headMs:751}}),false);
  assert.equal(sameLevelDisplay(base,{...copy,waveform:{...copy.waveform!,microphone:{firstBin:0,bins:[1,3,null]}}}),false);
});

test("time spent hidden is not reported as a stalled native reader",async()=>{
  let mono=1000;const wall=10000;const anomalies:string[]=[];
  const session=new InputLevelSession();session.reset(id);
  let revision=1;
  const read=new RecoverableRead(id,session,sharedClock(mono,wall),{mono:()=>mono,wall:()=>wall,
    invoke:()=>Promise.resolve(level(revision++)),
    revision:v=>({revision:(v as {revision:number}).revision,reportAgeMs:0}),
    onAnomaly:kind=>anomalies.push(kind)});
  for(let i=0;i<3;i++){read.poll();await flush();mono+=100;}
  assert.deepEqual(anomalies,[]);
  // Hidden for a minute, with no reads. Coming back resets what counts as quiet.
  mono+=60000;
  read.resume();read.poll();await flush();
  assert.deepEqual(anomalies.filter(kind=>kind==="stalled"||kind==="failed"),[]);
});
