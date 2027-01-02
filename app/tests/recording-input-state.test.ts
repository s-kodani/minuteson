import test from "node:test";
import assert from "node:assert/strict";
import {checkedInputStatus,INPUT_FRESH_MS,RecordingInputSession,inputLabel,type InputNotice} from "../src/recording-input-state.ts";
import {InputLevelClock} from "../src/input-level-state.ts";

const owner="735027d4-a03e-43d3-830a-21e767dfaf88";
const connected={state:"connected" as const,sourceEpoch:1,interruptions:0,reason:null};
const report=()=>({schemaVersion:4,ownerId:owner,revision:1,reportAgeMs:0,microphone:connected,system:connected,notices:[] as InputNotice[],noticeLoss:{microphone:0,system:0}});
const interrupted=(input:"microphone"|"system"="microphone",target:"main"|"recorder"="main"):InputNotice=>{
  const status={state:"disconnected" as const,sourceEpoch:1,interruptions:1,reason:input==="microphone"?"device_disconnected":"stream_stopped"};
  return {id:`${owner}:${input}:1:interrupted`,input,target,kind:"interrupted",interruptions:1,recipientId:null,delivery:{sequence:1,generation:1,leaseAgeMs:null,rendered:false,status,receiveId:null}};
};
const issue=(input:"microphone"|"system"="microphone")=>({...report(),revision:2,[input]:interrupted(input).delivery.status,notices:[interrupted(input)]});

test("only current queued status is accepted with exact owner, fields and track state",()=>{
  assert.deepEqual(checkedInputStatus(report(),owner),report());assert.deepEqual(checkedInputStatus(issue(),owner),issue());
  for(const bad of [null,[],{}, {...report(),schemaVersion:3},{...report(),ownerId:"wrong"},{...report(),revision:0},{...report(),reportAgeMs:NaN},{...report(),extra:true},
    {...report(),noticeLoss:undefined},{...report(),microphone:{...connected,sourceEpoch:0}},{...report(),microphone:{...connected,interruptions:1}},
    {...report(),microphone:{...connected,reason:"stream_stopped"}},{...issue(),microphone:{...issue().microphone,reason:null}}])assert.throws(()=>checkedInputStatus(bad,owner));
});
test("historical queue notices require exact event identity, delivery and bounded loss",()=>{
  const n=interrupted();
  for(const bad of [{...n,id:"wrong"},{...n,target:"all"},{...n,delivery:undefined},{...n,delivery:{...n.delivery,sequence:2}},
    {...n,delivery:{...n.delivery,generation:0}},{...n,delivery:{...n.delivery,rendered:true}},
    {...n,recipientId:owner},{...n,delivery:{...n.delivery,receiveId:owner}},
    {...n,delivery:{...n.delivery,status:{...n.delivery.status,reason:"stream_stopped"}}}])assert.throws(()=>checkedInputStatus({...issue(),notices:[bad]},owner));
  assert.throws(()=>checkedInputStatus({...report(),notices:[n]},owner));
  assert.throws(()=>checkedInputStatus({...issue(),noticeLoss:{microphone:3,system:0}},owner));
  assert.deepEqual(checkedInputStatus(issue("system"),owner),issue("system"));
});
test("heartbeat freshness does not prove audio samples or save confirmation",()=>{
  const s=new RecordingInputSession();s.reset(owner);s.accept(report(),100);
  assert.equal(s.read(100+INPUT_FRESH_MS).microphone.state,"connected");assert.equal(s.read(101+INPUT_FRESH_MS).microphone.state,"stale");
  s.reset(owner);s.accept(report(),0);s.accept({...report(),revision:2},800);assert.equal(s.read(1001).microphone.state,"connected");assert.equal(s.read(800+INPUT_FRESH_MS).microphone.state,"connected");assert.equal(s.read(801+INPUT_FRESH_MS).microphone.state,"stale");
});
test("a status update that is late by about a second keeps the last reported state; only a 5 s gap is stale",()=>{
  // The helper writes every 500 ms and the screen reads every 500 ms, so a healthy read can see a 1.2 s old file.
  const s=new RecordingInputSession();s.reset(owner);s.accept(report(),0);
  assert.equal(s.read(1200).microphone.state,"connected");assert.equal(s.read(1200).system.state,"connected");
  s.accept({...report(),revision:2},1500);assert.equal(s.read(2700).microphone.state,"connected");
  assert.equal(s.read(5500).microphone.state,"connected");
  assert.equal(s.read(6501).microphone.state,"stale");assert.equal(s.read(6501).system.state,"stale");assert.deepEqual(s.read(6501).notices,[]);
  // A reported change is shown at once, not after a stale wait.
  s.reset(owner);s.accept(report(),0);s.accept({...issue(),revision:2},100);assert.equal(s.read(100).microphone.state,"disconnected");

});
test("source generations and queue loss cannot reverse",()=>{
  const s=new RecordingInputSession();s.reset(owner);s.accept(report(),0);s.accept(issue(),1);
  assert.equal(s.read(1).microphone.state,"disconnected");
  assert.throws(()=>s.accept({...report(),revision:3,microphone:{...connected,interruptions:1}},2));
  const recovered={...report(),revision:3,microphone:{...connected,sourceEpoch:2,interruptions:1},notices:[]};s.accept(recovered,3);
  assert.equal(s.read(3).microphone.state,"connected");
  s.accept({...recovered,revision:4,noticeLoss:{microphone:1,system:0}},4);
  assert.throws(()=>s.accept({...recovered,revision:5},5));
});
test("notice ownership and rendered proof cannot reverse across absent projections",()=>{
  const a="ed134978-12fc-4c5e-8e3f-372acbd44ad0",b="539640c5-f04c-4d91-96f2-36e37008fe1d";
  const claimed=(generation:number,recipientId:string,rendered:boolean)=>{const n=interrupted();
    return {...issue(),notices:[{...n,recipientId,delivery:{...n.delivery,generation,leaseAgeMs:0,receiveId:owner,rendered}}]};};
  const s=new RecordingInputSession();s.reset(owner);s.accept(claimed(1,a,true),0);s.accept({...issue(),notices:[]},1);
  for(const bad of [claimed(1,b,true),claimed(1,a,false),claimed(2,a,false)])assert.throws(()=>s.accept(bad,2));
  s.reset(owner);s.accept(claimed(1,a,false),0);assert.equal(s.accept(claimed(2,b,false),1),true);
});
test("the key order of an unchanged status is not a change",()=>{
  const s=new RecordingInputSession();s.reset(owner);s.accept(report(),0);
  assert.equal(s.accept({...report(),microphone:{reason:null,interruptions:0,sourceEpoch:1,state:"connected"}},1),true);
});
test("stop, ownership replacement and reversing clocks never resurrect a claim",()=>{
  const s=new RecordingInputSession();s.reset(owner);s.accept(report(),100);assert.equal(s.read(99).microphone.state,"unknown");assert.throws(()=>s.accept(report(),101));
  s.reset(owner);s.accept({...report(),microphone:{...connected,state:"stopped"}},0);assert.throws(()=>s.accept({...report(),revision:2},1));
  s.reset(null);assert.equal(s.read(200).microphone.state,"unknown");assert.throws(()=>s.accept(report(),200));
  s.reset("735027d4-a03e-43d3-830a-21e767dfaf89");assert.throws(()=>s.accept(report(),200));
});
test("paired input status remains independent and explicit",()=>{
  const s=new RecordingInputSession();s.reset(owner);s.accept({...report(),system:null},0);
  assert.equal(s.read(0).system.state,"unknown");assert.throws(()=>s.accept({...report(),revision:2},1));
  s.reset(owner);s.accept(report(),0);s.accept(issue("system"),1);
  assert.equal(s.read(1).microphone.state,"connected");assert.equal(s.read(1).system.state,"disconnected");
  assert.match(inputLabel(s.read(1).system,"system"),/取得処理が停止/u);
  assert.match(inputLabel({state:"unknown"},"microphone"),/確認できません/u);
});
test("sleep-related clock changes make both inputs stale without an audio claim",()=>{
  const clock=new InputLevelClock(100,100000),s=new RecordingInputSession();s.reset(owner);s.accept(report(),clock.read(100,100000));
  assert.equal(s.read(clock.read(101,101100)).microphone.state,"connected");assert.equal(s.read(clock.read(102,100100+INPUT_FRESH_MS)).microphone.state,"stale");
});

test("invalid audio data is a recoverable reason for both independent inputs",()=>{
  for(const input of ["microphone","system"] as const){
    const status={...connected,state:"unavailable",interruptions:1,reason:"invalid_audio_data"};
    const value={...report(),[input]:status};
    assert.deepEqual(checkedInputStatus(value,owner),value);
    const session=new RecordingInputSession();session.reset(owner);session.accept(value,0);
    assert.equal(inputLabel(session.read(0)[input],input),"音声データの異常により再取得中");
    assert.equal(session.read(0)[input==="microphone"?"system":"microphone"].state,"connected");
    assert.deepEqual(session.read(0).notices,[]);
  }
});
