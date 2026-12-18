import test from "node:test";
import assert from "node:assert/strict";
import {RecorderWaveformHead,RecorderWaveformHistory,waveformBars,waveformBinMs,waveformDisplayDelayMs,type WaveformSlot} from "../src/recorder-waveform-state.ts";
// The recorder time at which `bin` is the right-most displayed slot.
const headFor=(bin:number)=>(bin+1)*250+1000;
const lane=(firstBin:number,...bins:(number|null)[])=>({firstBin,bins});
const tail=(values:readonly WaveformSlot[],count:number)=>values.slice(-count);

test("the shared time axis is 64 bars of 250 ms shown one second late",()=>{
  assert.deepEqual([waveformBars,waveformBinMs,waveformDisplayDelayMs],[64,250,1000]);
});

test("merge_places_bins_by_index_and_fills_late_gaps",()=>{
  const history=new RecorderWaveformHistory();
  history.merge(lane(10,300,400,500));
  assert.deepEqual(tail(history.slots(headFor(12)),5),[null,null,.3,.4,.5]);
  history.merge(lane(8,100,200));
  assert.deepEqual(tail(history.slots(headFor(12)),5),[.1,.2,.3,.4,.5]);
  assert.equal(history.slots(headFor(12)).length,waveformBars);
});

test("right_edge_lags_by_display_delay",()=>{
  const history=new RecorderWaveformHistory();
  history.merge(lane(11,110,120));
  assert.equal(history.slots(13*250+1000).at(-1),.12);
  assert.equal(history.slots(13*250+999).at(-1),.11);
});

test("bins_beyond_head_are_hidden",()=>{
  const history=new RecorderWaveformHistory();
  // The publication's recorder time lags behind its confirmed bins.
  history.merge(lane(0,10,20,30,40,50,60,70,80,90,100));
  const slots=history.slots(headFor(2));
  assert.deepEqual(tail(slots,4),[null,.01,.02,.03]);
  assert.equal(slots.filter(value=>value!==null).length,3);
});

test("quiet_and_gap_are_distinct",()=>{
  const history=new RecorderWaveformHistory();
  history.merge(lane(5,-1,null,0,1000));
  assert.deepEqual(tail(history.slots(headFor(8)),4),["quiet",null,0,1]);
});

test("first_value_wins",()=>{
  const history=new RecorderWaveformHistory();
  history.merge(lane(5,500,null));
  history.merge(lane(5,900,900,900));
  assert.deepEqual(tail(history.slots(headFor(7)),3),[.5,null,.9]);
});

test("clock_reset_keeps_history",()=>{
  const history=new RecorderWaveformHistory();
  history.merge(lane(40,400,410));
  history.slots(headFor(200));
  // The caller rebuilds the time mapping; an earlier head still finds the bins.
  assert.deepEqual(tail(history.slots(headFor(41)),2),[.4,.41]);
});

test("empty_until_origin",()=>{
  const history=new RecorderWaveformHistory(),head=new RecorderWaveformHead();
  assert.equal(head.read(null,50_000,1_795_740_000_000),null);
  // Less than one displayed bin has elapsed, or the head is unusable.
  for(const headMs of [0,1249,Number.NaN])assert.deepEqual(history.slots(headMs),[]);
  assert.ok(history.slots(headFor(100)).every(value=>value===null));
});

test("only the newest 120 bins are retained, including across a long omitted range",()=>{
  const history=new RecorderWaveformHistory();
  history.merge(lane(0,...Array<number>(120).fill(100)));
  history.merge(lane(120,200));
  assert.equal(history.slots(headFor(63)).at(-1-63),null,"bin 0 outlived the retention");
  assert.equal(history.slots(headFor(64)).at(-1-63),.1);
  history.merge(lane(1000,300));
  assert.ok(history.slots(headFor(120)).every(value=>value===null));
  assert.equal(history.slots(headFor(1000)).at(-1),.3);
  // A publication older than the retained range cannot return.
  history.merge(lane(100,400));
  assert.ok(history.slots(headFor(100)).every(value=>value===null));
});

test("a lane without confirmed bins leaves the history untouched",()=>{
  const history=new RecorderWaveformHistory();
  history.merge(lane(500,300));
  history.merge(lane(0));
  assert.equal(history.slots(headFor(500)).at(-1),.3);
});

test("unchanged slots keep the same array so repaints can be skipped",()=>{
  const history=new RecorderWaveformHistory();
  history.merge(lane(10,300));
  const first=history.slots(headFor(10));
  assert.equal(history.slots(headFor(10)+100),first);
  assert.notEqual(history.slots(headFor(11)),first);
});

test("the time axis holds still while publications stop and jumps to the present when they resume",()=>{
  const head=new RecorderWaveformHead();
  assert.equal(head.read(null),null,"nothing has been published yet");
  assert.equal(head.read(5000),5000);
  // Reads fail or the recorder is starved: no estimate runs on this window's clocks.
  for(let i=0;i<100;i++)assert.equal(head.read(null),5000);
  assert.equal(head.read(23_000),23_000,"a new publication moves it straight to the present");
});

test("a stopped time axis keeps the bars where they were and the resumed one fills the missed bins",()=>{
  const history=new RecorderWaveformHistory(),head=new RecorderWaveformHead();
  history.merge(lane(10,300));
  const before=history.slots(head.read(headFor(10))!);
  assert.equal(history.slots(head.read(null)!),before,"nothing repaints while publications are missing");
  history.merge({firstBin:11,bins:[400,500,600,700]});
  const after=history.slots(head.read(headFor(14))!);
  assert.deepEqual(after.slice(-4),[.4,.5,.6,.7]);
});
