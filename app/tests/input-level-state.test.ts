import test from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {waveformBinMs} from "../src/recorder-waveform-state.ts";
import {checkedInputLevels,InputLevelClock,InputLevelSession,visibleLevel,type LevelTrack} from "../src/input-level-state.ts";
const id="735027d4-a03e-43d3-830a-21e767dfaf88",other="735027d4-a03e-43d3-830a-21e767dfaf89";
const measured:LevelTrack={state:"measured",windowFrames:1024,ageMs:20,rms:0.5,peak:1};
const waiting:LevelTrack={state:"waiting",windowFrames:null,ageMs:null,rms:null,peak:null};
const quiet:LevelTrack={state:"quiet",windowFrames:null,ageMs:null,rms:null,peak:null};
const wave=()=>({binMs:250,elapsedMs:5000,microphone:{firstBin:10,bins:[312,0,null]},system:{firstBin:10,bins:[-1,840,null]}});
const report=()=>({schemaVersion:2,ownerId:id,revision:1,reportAgeMs:30,microphone:{...measured},system:{...waiting},waveform:wave()});
test("bounded telemetry keeps both independent tracks without inferring connection or silence",()=>{
  const r=checkedInputLevels(report(),id);assert.deepEqual(r.microphone,measured);assert.deepEqual(r.system,waiting);assert.deepEqual(r.waveform,wave());
});
test("the screen accepts the bin width and count that the recorder publishes",()=>{
  const source=readFileSync(new URL("../../crates/mon-core/src/capture/waveform.rs",import.meta.url),"utf8");
  const constant=(name:string)=>Number(source.match(new RegExp(`const ${name}: \\w+ = (\\d+);`))?.[1]);
  // 16 kHz frames per millisecond.
  const binMs=constant("WAVEFORM_BIN_FRAMES")/16,count=constant("WAVEFORM_BINS");
  assert.equal(waveformBinMs,binMs);
  const sized=(size:number)=>{const lane={firstBin:0,bins:Array(size).fill(0)};return {...report(),waveform:{binMs,elapsedMs:0,microphone:lane,system:lane}};};
  assert.equal(checkedInputLevels(sized(count),id).waveform?.microphone.bins.length,count);
  assert.throws(()=>checkedInputLevels(sized(count+1),id));
});
test("zero is measured silence with no fabricated finite decibel value",()=>{
  assert.deepEqual(visibleLevel({...measured,rms:0,peak:0},0,0),{state:"measured",rms:0,peak:0,rmsDbFS:null,peakDbFS:null,clipping:false});
  assert.deepEqual(visibleLevel(waiting,0,0),{state:"waiting"});
});
test("actual amplitudes determine dBFS and clipping; visualization need not clamp the evidence",()=>{
  const level=visibleLevel({...measured,rms:0.5,peak:2},0,0);assert.equal(level.state,"measured");
  if(level.state==="measured"){assert.equal(level.clipping,true);assert.equal(level.peak,2);assert.ok(Math.abs(level.rmsDbFS!+6.020599913)<1e-8);assert.ok(Math.abs(level.peakDbFS!-6.020599913)<1e-8);}
});
test("wrong owner, invalid version/age, missing and unknown fields are rejected",()=>{
  const base=report();
  for(const bad of [null,[],{...base,ownerId:other},{...base,ownerId:id.toUpperCase()},{...base,schemaVersion:1},{...base,schemaVersion:3},{...base,revision:0},{...base,revision:1.5},{...base,revision:Number.MAX_SAFE_INTEGER+1},{...base,reportAgeMs:-1},{...base,extra:0},{...base,system:undefined},{...base,waveform:undefined}])assert.throws(()=>checkedInputLevels(bad,id));
});
test("non-finite, impossible or incomplete PCM measurements never become meters",()=>{
  for(const microphone of [{...measured,rms:NaN},{...measured,peak:Infinity},{...measured,rms:-1},{...measured,rms:2},{...measured,peak:17},{...measured,windowFrames:0},{...measured,windowFrames:1_000_001},{...measured,ageMs:0.5},{...measured,peak:null},{...waiting,peak:0},{...measured,extra:0}])assert.throws(()=>checkedInputLevels({...report(),microphone},id));
});
test("callback age, native publication age and local elapsed time all count toward freshness",()=>{
  assert.equal(visibleLevel(measured,30,950).state,"measured");assert.equal(visibleLevel(measured,30,951).state,"stale");
  for(const bad of [-1,NaN,Infinity])assert.equal(visibleLevel(measured,0,bad).state,"unavailable");
});
test("repeated polling cannot freshen an old publication; lower revisions do not replace it",()=>{
  const s=new InputLevelSession();s.reset(id);assert.equal(s.accept(report(),100),true);
  assert.equal(s.accept({...report(),reportAgeMs:50},900),false);assert.equal(s.read(1100).microphone.state,"stale");
  assert.equal(s.accept({...report(),revision:2},1200),true);assert.equal(s.accept(report(),1250),false);assert.equal(s.read(1250).microphone.state,"measured");
});
test("same-revision contradictions and backward publication age are rejected",()=>{
  const s=new InputLevelSession();s.reset(id);s.accept(report(),100);
  assert.throws(()=>s.accept({...report(),microphone:{...measured,peak:2}},200));assert.throws(()=>s.accept({...report(),reportAgeMs:0},200));
});
test("owner reset, cleared state and local clock reversal do not reuse old values",()=>{
  const s=new InputLevelSession();assert.throws(()=>s.accept(report(),0));s.reset(id);s.accept(report(),100);
  assert.equal(s.read(90).microphone.state,"unavailable");assert.throws(()=>s.accept(report(),90));s.reset(other);
  assert.equal(s.read(200).microphone.state,"unavailable");assert.throws(()=>s.accept(report(),200));s.reset(null);assert.equal(s.read(200).system.state,"unavailable");
});
test("native age leaps forward are honored without resetting the local freshness baseline",()=>{
  const s=new InputLevelSession();s.reset(id);s.accept(report(),100);
  assert.equal(s.accept({...report(),reportAgeMs:90000},101),false);
  assert.equal(s.read(101).microphone.state,"stale");
  assert.throws(()=>s.accept({...report(),reportAgeMs:89999},102));
});
test("reversal after a later read invalidates the epoch until explicit reset",()=>{
  const s=new InputLevelSession();s.reset(id);s.accept(report(),100);s.read(900);
  assert.equal(s.read(800).microphone.state,"unavailable");assert.equal(s.read(901).microphone.state,"unavailable");
  assert.throws(()=>s.accept({...report(),revision:2},902));s.reset(id);s.accept({...report(),revision:2},902);assert.equal(s.read(903).microphone.state,"measured");
});
test("sleep advances freshness even if the WebView performance clock pauses",()=>{
  const clock=new InputLevelClock(100,100000),s=new InputLevelSession();s.reset(id);
  s.accept(report(),clock.read(100,100000));
  assert.equal(s.read(clock.read(101,190000)).microphone.state,"stale");
  s.accept({...report(),revision:2},clock.read(102,190001));
  assert.equal(s.read(clock.read(103,190002)).microphone.state,"measured");
});
test("wall or performance reversal invalidates the owner's clock instead of freshening old audio",()=>{
  for(const [mono,wall] of [[99,100001],[101,99999],[NaN,100001],[101,Infinity]]){
    const clock=new InputLevelClock(100,100000);
    assert.ok(Number.isNaN(clock.read(mono,wall)));
    assert.ok(Number.isNaN(clock.read(102,100002)));
  }
  assert.ok(Number.isNaN(new InputLevelClock(-1,100).read(0,101)));
});
test("schema 1 publications are rejected and a recording without a waveform origin is accepted",()=>{
  const {waveform:_,...legacy}=report();
  assert.throws(()=>checkedInputLevels({...legacy,schemaVersion:1},id));
  assert.equal(checkedInputLevels({...report(),waveform:null},id).waveform,null);
});
test("quiet PC audio is accepted without values; quiet microphones and quiet values are rejected",()=>{
  assert.deepEqual(checkedInputLevels({...report(),system:{...quiet}},id).system,quiet);
  assert.throws(()=>checkedInputLevels({...report(),microphone:{...quiet}},id));
  for(const system of [{...quiet,peak:0},{...quiet,ageMs:0},{...quiet,extra:0}])assert.throws(()=>checkedInputLevels({...report(),system},id));
  assert.deepEqual(visibleLevel(quiet,0,0),{state:"quiet"});
});
test("a quiet claim expires with its publication instead of reading as current silence",()=>{
  assert.deepEqual(visibleLevel(quiet,30,970),{state:"quiet"});
  assert.deepEqual(visibleLevel(quiet,30,971),{state:"stale"});
});
test("impossible waveform shapes reject the whole publication",()=>{
  const w=wave();
  for(const waveform of [[],{...w,binMs:100},{...w,elapsedMs:-1},{...w,elapsedMs:1.5},{...w,extra:0},{...w,system:undefined},
    {...w,microphone:{firstBin:10,bins:[-1,0,null]}},{...w,microphone:{firstBin:10,bins:[1001,0,null]}},{...w,system:{firstBin:10,bins:[-2,0,null]}},
    {...w,system:{firstBin:10,bins:[0.5,0,null]}},{...w,system:{firstBin:10,bins:["0",0,null]}},{...w,system:{firstBin:-1,bins:[0,0,null]}},
    {...w,system:{firstBin:11,bins:[0,0,null]}},{...w,system:{firstBin:10,bins:[0,0,null],extra:0}},
    {...w,microphone:{firstBin:0,bins:Array(121).fill(0)},system:{firstBin:0,bins:Array(121).fill(0)}}])
    assert.throws(()=>checkedInputLevels({...report(),waveform},id),JSON.stringify(waveform));
});
test("recorder time lagging behind the confirmed bins is not an error",()=>{
  assert.equal(checkedInputLevels({...report(),waveform:{...wave(),elapsedMs:0}},id).waveform?.elapsedMs,0);
});
test("the waveform head is the publication's own recorder time and never runs on local time",()=>{
  const s=new InputLevelSession();s.reset(id);
  assert.equal(s.read(50).waveform,null);
  s.accept(report(),100);
  assert.deepEqual(s.read(100).waveform,{headMs:5000,microphone:wave().microphone,system:wave().system});
  // A silent recorder: neither the passing time nor the growing age moves it.
  assert.equal(s.read(600).waveform?.headMs,5000);
  // The native reader reports the same publication as older.
  s.accept({...report(),reportAgeMs:900},700);
  assert.equal(s.read(700).waveform?.headMs,5000);
  assert.equal(s.read(60_000).waveform?.headMs,5000);
  assert.equal(s.read(650).waveform,null,"a reversed screen clock kept its time mapping");
  s.reset(id);s.accept(report(),100);s.accept({...report(),revision:2,waveform:null},800);
  assert.equal(s.read(900).waveform,null);
  // The next publication moves the head straight to the present.
  s.reset(id);s.accept(report(),100);s.accept({...report(),revision:2,waveform:{...wave(),elapsedMs:65_000}},200);
  assert.equal(s.read(300).waveform?.headMs,65_000);
});
