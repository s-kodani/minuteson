import assert from "node:assert/strict";
import test from "node:test";
import {checkedWrites,confirmsWrite,WriteWatch,WRITE_ALERT_MS,type WriteSnapshot,type WriteTrack} from "../src/recording-write-state.ts";

const owner="12345678-1234-4123-8123-123456789abc";
const waiting:WriteTrack={state:"waiting",frames:null,ageMs:null};
const unavailable:WriteTrack={state:"unavailable",frames:null,ageMs:null};
const written=(ageMs:number):WriteTrack=>({state:"written",frames:64000,ageMs});
const snapshot=(microphone:WriteTrack,system:WriteTrack):WriteSnapshot=>({schemaVersion:1,ownerId:owner,revision:1,microphone,system});

test("write evidence is rejected unless it belongs to the recording and is well formed",()=>{
  const good=snapshot(written(0),waiting);
  assert.deepEqual(checkedWrites(good,owner),good);
  assert.throws(()=>checkedWrites(good,"87654321-1234-4123-8123-123456789abc"));
  for(const track of [{state:"written",frames:0,ageMs:0},{state:"waiting",frames:1,ageMs:null},{state:"saved",frames:null,ageMs:null}])
    assert.throws(()=>checkedWrites({...good,system:track},owner));
});

test("one input with a recent write confirms saving",()=>{
  assert.equal(confirmsWrite(snapshot(written(6000),waiting)),true);
  assert.equal(confirmsWrite(snapshot(unavailable,written(0))),true);
  assert.equal(confirmsWrite(snapshot(written(6001),written(9000))),false);
  assert.equal(confirmsWrite(snapshot(waiting,waiting)),false);
  assert.equal(confirmsWrite(snapshot(unavailable,unavailable)),false);
});

/** Ticks every 500 ms from `from` to `to` and returns the last answer. */
const run=(watch:WriteWatch,from:number,to:number)=>{let problem=false;for(let at=from;at<=to;at+=500)problem=watch.tick(at);return problem;};

test("a problem is raised only after writes stay unconfirmed, and a confirmed write clears it",()=>{
  const watch=new WriteWatch(1000);
  assert.equal(run(watch,1000,1000+WRITE_ALERT_MS-500),false);
  assert.equal(watch.tick(1000+WRITE_ALERT_MS),true);
  watch.confirm(30000);
  assert.equal(watch.tick(30000),false);
  assert.equal(run(watch,30500,30000+WRITE_ALERT_MS-500),false);
  assert.equal(watch.tick(30000+WRITE_ALERT_MS),true);
});

test("time without observation (hidden window, sleep) does not count",()=>{
  const watch=new WriteWatch(0);
  run(watch,0,10000);
  assert.equal(watch.tick(600000),false);
  assert.equal(run(watch,600500,600000+WRITE_ALERT_MS-500),false);
  assert.equal(watch.tick(600000+WRITE_ALERT_MS),true);
  // A problem already reported stays reported until a write is confirmed.
  assert.equal(watch.tick(900000),true);
});
