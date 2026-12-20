import {test} from "node:test";
import assert from "node:assert/strict";
import {voiceStartRequest,registrationName,voiceMatchLabel,initialVoiceSelection,selectedVoiceWindows,voiceWindowKey,type VoiceContext,type VoiceCandidate} from "../src/voice-state.ts";
const context:VoiceContext={supported:true,analysisId:"a",workingHash:"b".repeat(64),bookHash:"c".repeat(64),people:[{id:"p",name:"田中",version:1,samples:[]}],matches:[],registrationCandidates:[],windows:[{speakerId:"s",trackId:"t",startUs:0,endUs:2e6}]};
test("enrollment explicitly binds the selected speaker, person and current editor/registry",()=>{
  assert.deepEqual(voiceStartRequest("m",context,"s",null," 田中 ","op"),{meetingId:"m",operationId:"op",analysisId:"a",workingHash:context.workingHash,bookHash:context.bookHash,speakerId:"s",personId:null,personName:"田中"});
  assert.equal(voiceStartRequest("m",context,"s","p","ignored","op").personName,null);
});
test("voice library preserves names for both embedding models when adding a sample to an existing person",async()=>{
  const {voicePersonModels}=await import("../src/voice-state.ts");
  const common={id:"sample",extractorVersion:"sherpa-1.13.8-mono16k-normalized-v1",sourceMeetingId:"m",sourceAvailable:true,audioAvailable:true,audioStorageState:"ready" as const,startUs:0,endUs:2e6,createdAt:1};
  const person={...context.people[0],samples:[
    {...common,modelHash:"1a331345f04805badbb495c775a6ddffcdd1a732567d5ec8b3d5749e3c7a5e4b",modelName:"3D-Speaker ERes2Net base"},
    {...common,id:"additional",modelHash:"ad4a1802485d8b34c722d2a9d04249662f2ece5d28a7a039063ca22f515a789e",modelName:"NVIDIA TitaNet small"},
  ]};
  assert.equal(voicePersonModels(person),"3D-Speaker ERes2Net base / NVIDIA TitaNet small");
  assert.equal(voiceStartRequest("m",{...context,people:[person]},"s",person.id,"","new-model-operation").personId,person.id);
});
test("unsupported platforms, stale people and ineligible mixed voices do not start enrollment",()=>{
  assert.throws(()=>voiceStartRequest("m",{...context,supported:false},"s",null,"田中","op"),/この環境/);
  assert.throws(()=>voiceStartRequest("m",context,"missing",null,"田中","op"),/単独/);
  assert.throws(()=>voiceStartRequest("m",context,"s","missing","","op"),/人物/);
  for(const name of [" ","a".repeat(201),"bad\nname"]){assert.throws(()=>registrationName(name));}
  assert.equal(voiceMatchLabel("candidate"),"候補");assert.equal(voiceMatchLabel("automatic"),"自動識別");
});

test("manual registration binds only selected candidates without using matching windows",()=>{
  const candidates:VoiceCandidate[]=Array.from({length:4},(_,i)=>({speakerId:"manual",trackId:"t",startUs:i*10e6,endUs:i*10e6+(i===2?5e6:2e6),utteranceId:`u${i}`,text:`発言${i}`}));
  const c={...context,registrationCandidates:candidates,windows:[]};
  const keys=initialVoiceSelection(candidates);
  assert.deepEqual(keys,[voiceWindowKey(candidates[2]),voiceWindowKey(candidates[0])]);
  const request=voiceStartRequest("m",c,"manual",null,"田中","op",[keys[0]]);
  assert.deepEqual(request.selectedWindows,[{speakerId:"manual",trackId:"t",startUs:20e6,endUs:25e6}]);
  assert.equal(Object.hasOwn(request.selectedWindows![0],"text"),false);
  for(const selected of [[],[keys[0],keys[0]],[...keys,voiceWindowKey(candidates[1])],["stale"]]){
    assert.throws(()=>selectedVoiceWindows(candidates,"manual",selected));
  }
  assert.throws(()=>selectedVoiceWindows(candidates,"another",keys));
  assert.throws(()=>voiceStartRequest("m",{...c,registrationCandidates:[]},"manual",null,"田中","op",keys));
});

test("voice completion receipts bind the exact job specification without fabricating an analysis revision",async()=>{
  const {verifiedJobOutput,JobNotificationTracker}=await import("../src/job-notification-state.ts");
  const queued={id:"voice-job",meetingId:"meeting",meetingTitle:"会議",kind:"voice_registration" as const,state:"queued",operationId:"operation",inputHash:"a".repeat(64),specHash:"b".repeat(64),completedUnits:0,totalUnits:1,errorCode:null,outputAnalysisId:null,pauseReason:null,retryOfJobId:null,attempt:1,createdAt:100,updatedAt:100};
  const job={...queued,state:"succeeded",completedUnits:1,updatedAt:200};
  const proof={job,contentHash:job.specHash,publicationState:"voice"};
  assert.equal(verifiedJobOutput(job,proof),"voice");
  assert.throws(()=>verifiedJobOutput(job,{...proof,contentHash:"c".repeat(64)}),/完了記録/);
  const tracker=new JobNotificationTracker(0);tracker.ingest([queued]);assert.equal(tracker.ingest([job]).pending.length,1);assert.match(tracker.confirmOutput(job,"voice")!.message,/声の登録/);
});

const eres="1a331345".padEnd(64,"0"),titan="ad4a1802".padEnd(64,"0"),otherTitan="bbbbbbbb".padEnd(64,"0");
const librarySample=(id:string,modelHash:string,modelName:string|null)=>({id,modelHash,modelName,extractorVersion:"v",sourceMeetingId:null,sourceAvailable:false,audioAvailable:true,audioStorageState:"ready" as const,startUs:0,endUs:2e6,createdAt:0});
const libraryPeople=[
  {id:"a",name:"田中",version:1,samples:[librarySample("a1",titan,"NVIDIA TitaNet small"),librarySample("a2",eres,"3D-Speaker ERes2Net base"),librarySample("a3",titan,"NVIDIA TitaNet small")]},
  {id:"b",name:"佐藤",version:1,samples:[librarySample("b1",eres,"3D-Speaker ERes2Net base")]},
  {id:"c",name:"鈴木",version:1,samples:[]},
];

test("voice model choices list only the models of registered samples, once each, ordered by name",async()=>{
  const {voiceModelOptions}=await import("../src/voice-state.ts");
  assert.deepEqual(voiceModelOptions(libraryPeople),[
    {modelHash:eres,label:"3D-Speaker ERes2Net base"},
    {modelHash:titan,label:"NVIDIA TitaNet small"},
  ]);
  assert.deepEqual(voiceModelOptions([...libraryPeople].reverse()),voiceModelOptions(libraryPeople));
  assert.deepEqual(voiceModelOptions([libraryPeople[2]]),[]);
});

test("voice model choices distinguish different models that share a display name",async()=>{
  const {voiceModelOptions}=await import("../src/voice-state.ts");
  const people=[{...libraryPeople[0],samples:[librarySample("x",otherTitan,"NVIDIA TitaNet small"),librarySample("y",titan,"NVIDIA TitaNet small"),librarySample("z",eres,"3D-Speaker ERes2Net base"),librarySample("u",otherTitan.replace("bbbbbbbb","cccccccc"),null)]}];
  assert.deepEqual(voiceModelOptions(people).map(o=>o.label),[
    "3D-Speaker ERes2Net base",
    "NVIDIA TitaNet small（ad4a1802）",
    "NVIDIA TitaNet small（bbbbbbbb）",
    "モデル名不明（モデルID cccccccc）",
  ]);
});

test("filtering by model keeps matching people and samples with their original numbers",async()=>{
  const {filterVoicePeople}=await import("../src/voice-state.ts");
  const view=(modelHash:string)=>filterVoicePeople(libraryPeople,modelHash).map(v=>[v.person.id,v.samples.map(s=>[s.sample.id,s.number])]);
  assert.deepEqual(view(""),[["a",[["a1",1],["a2",2],["a3",3]]],["b",[["b1",1]]],["c",[]]]);
  assert.deepEqual(view(eres),[["a",[["a2",2]]],["b",[["b1",1]]]]);
  assert.deepEqual(view(titan),[["a",[["a1",1],["a3",3]]]]);
  assert.deepEqual(view(otherTitan),[]);
  assert.equal(filterVoicePeople(libraryPeople,titan)[0].person,libraryPeople[0],"the person row keeps whole-person values");
});

test("a selected model returns to all models once it has no registered sample",async()=>{
  const {keepVoiceModel}=await import("../src/voice-state.ts");
  assert.equal(keepVoiceModel(libraryPeople,titan),titan);
  assert.equal(keepVoiceModel(libraryPeople.slice(1),titan),"");
  assert.equal(keepVoiceModel([],eres),"");
  assert.equal(keepVoiceModel(libraryPeople,""),"");
});
