// Live telemetry only. Never infer measurement from device connection or use
// an old publication's value to claim that audio is currently arriving.
export type LevelTrack =
  | {state:"measured";windowFrames:number;ageMs:number;rms:number;peak:number}
  | {state:"waiting"|"unavailable";windowFrames:null;ageMs:null;rms:null;peak:null}
  // PC audio only: capture is connected and nothing is playing.
  | {state:"quiet";windowFrames:null;ageMs:null;rms:null;peak:null};
// Confirmed 250 ms bins of the saved audio, indexed on the recorder's time axis:
// 0..1000 is the peak amplitude, -1 is quiet PC audio and null saved no audio.
export type WaveformLane={firstBin:number;bins:readonly (number|null)[]};
export type WaveformReport={binMs:250;elapsedMs:number;microphone:WaveformLane;system:WaveformLane};
// headMs is the recorder time of the publication itself: it never advances with
// the age of the publication or with this window's clock.
export type WaveformView={headMs:number;microphone:WaveformLane;system:WaveformLane};
export interface InputLevels {schemaVersion:2;ownerId:string;revision:number;reportAgeMs:number;microphone:LevelTrack;system:LevelTrack;waveform:WaveformReport|null}
export type VisibleLevel = {state:"waiting"|"unavailable"|"stale"|"quiet"} | {state:"measured";rms:number;peak:number;rmsDbFS:number|null;peakDbFS:number|null;clipping:boolean};
const record=(value:unknown,keys:string[])=>{
  if(!value||typeof value!=="object"||Array.isArray(value)||Object.keys(value).sort().join("|")!==keys.slice().sort().join("|"))throw Error("入力レベルの形式が不正です。");
  return value as Record<string,unknown>;
};
const integer=(v:unknown,min:number,max=Number.MAX_SAFE_INTEGER)=>typeof v==="number"&&Number.isSafeInteger(v)&&v>=min&&v<=max;
const owner=(v:unknown)=>typeof v==="string"&&/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/u.test(v);
const amplitude=(v:unknown)=>typeof v==="number"&&Number.isFinite(v)&&v>=0&&v<=16;
function track(value:unknown,system:boolean):LevelTrack {
  const t=record(value,["state","windowFrames","ageMs","rms","peak"]);
  if(t.state==="waiting"||t.state==="unavailable"||system&&t.state==="quiet"){
    if(t.windowFrames!==null||t.ageMs!==null||t.rms!==null||t.peak!==null)throw Error("未測定の入力レベルに測定値があります。");
    return {state:t.state,windowFrames:null,ageMs:null,rms:null,peak:null};
  }
  if(t.state!=="measured"||!integer(t.windowFrames,1,1_000_000)||!integer(t.ageMs,0)||!amplitude(t.rms)||!amplitude(t.peak)||Number(t.rms)>Number(t.peak)||t.peak===0&&t.rms!==0)throw Error("入力レベルの測定値が不正です。");
  return {state:"measured",windowFrames:t.windowFrames as number,ageMs:t.ageMs as number,rms:t.rms as number,peak:t.peak as number};
}
const waveformInvalid=()=>Error("入力波形の形式が不正です。");
function waveformLane(value:unknown,system:boolean):WaveformLane {
  const l=record(value,["firstBin","bins"]);
  if(!integer(l.firstBin,0)||!Array.isArray(l.bins)||l.bins.length>120||!integer((l.firstBin as number)+l.bins.length,0)||
    !l.bins.every(bin=>bin===null||integer(bin,system?-1:0,1000)))throw waveformInvalid();
  return {firstBin:l.firstBin as number,bins:l.bins.slice() as (number|null)[]};
}
function waveformReport(value:unknown):WaveformReport|null {
  if(value===null)return null;
  const w=record(value,["binMs","elapsedMs","microphone","system"]);
  if(w.binMs!==250||!integer(w.elapsedMs,0))throw waveformInvalid();
  const microphone=waveformLane(w.microphone,false),system=waveformLane(w.system,true);
  if(microphone.firstBin+microphone.bins.length!==system.firstBin+system.bins.length)throw waveformInvalid();
  return {binMs:250,elapsedMs:w.elapsedMs as number,microphone,system};
}
export function checkedInputLevels(value:unknown,expectedOwner:string):InputLevels {
  const r=record(value,["schemaVersion","ownerId","revision","reportAgeMs","microphone","system","waveform"]);
  if(r.schemaVersion!==2||!owner(r.ownerId)||r.ownerId!==expectedOwner||!integer(r.revision,1)||!integer(r.reportAgeMs,0))throw Error("入力レベルの対象または版が一致しません。");
  return {schemaVersion:2,ownerId:r.ownerId as string,revision:r.revision as number,reportAgeMs:r.reportAgeMs as number,microphone:track(r.microphone,false),system:track(r.system,true),waveform:waveformReport(r.waveform)};
}
function monotonic(value:number):boolean {return Number.isFinite(value)&&value>=0&&value<=Number.MAX_SAFE_INTEGER;}
// Some WebViews pause performance.now() during system sleep. Include wall-time
// advance conservatively; a reversing clock invalidates this owner epoch.
export class InputLevelClock {
  private lastMono:number;private lastWall:number;private invalid=false;
  private originMono:number;private originWall:number;
  constructor(originMono:number,originWall:number){
    this.originMono=originMono;this.originWall=originWall;
    this.lastMono=originMono;this.lastWall=originWall;
    this.invalid=!monotonic(originMono)||!monotonic(originWall);
  }
  read(mono:number,wall:number):number {
    if(!monotonic(mono)||!monotonic(wall)||mono<this.lastMono||wall<this.lastWall)this.invalid=true;
    if(this.invalid)return NaN;
    this.lastMono=mono;this.lastWall=wall;
    return Math.max(mono-this.originMono,wall-this.originWall);
  }
}
export function visibleLevel(track:LevelTrack,reportAgeMs:number,elapsedMs:number,maximumAgeMs=1000):VisibleLevel {
  if(!monotonic(reportAgeMs)||!monotonic(elapsedMs)||!monotonic(maximumAgeMs))return {state:"unavailable"};
  // Quiet claims the present, so it expires with its publication.
  if(track.state==="quiet")return {state:reportAgeMs+elapsedMs>maximumAgeMs?"stale":"quiet"};
  if(track.state!=="measured")return {state:track.state};
  if(track.ageMs+reportAgeMs+elapsedMs>maximumAgeMs)return {state:"stale"};
  return {state:"measured",rms:track.rms,peak:track.peak,rmsDbFS:track.rms===0?null:20*Math.log10(track.rms),peakDbFS:track.peak===0?null:20*Math.log10(track.peak),clipping:track.peak>=1};
}

export type LevelReading={microphone:VisibleLevel;system:VisibleLevel;waveform:WaveformView|null};
export const unavailableReading=():LevelReading=>({microphone:{state:"unavailable"},system:{state:"unavailable"},waveform:null});

export class InputLevelSession {
  private ownerId:string|null=null;
  private snapshot:InputLevels|null=null;
  private receivedAt:number|null=null;
  private reportedAge=0;
  private reportedAt:number|null=null;
  private lastReadAt:number|null=null;
  private clockFailed=false;
  // Native readers may increase reportAgeMs when reading the same immutable
  // publication again. That must neither reset its local age nor replace PCM.
  reset(ownerId:string|null){if(ownerId!==null&&!owner(ownerId))throw Error("入力確認の対象が不正です。");this.ownerId=ownerId;this.snapshot=null;this.receivedAt=null;this.reportedAge=0;this.reportedAt=null;this.lastReadAt=null;this.clockFailed=false;}
  accept(value:unknown,now:number):boolean {
    if(this.ownerId===null||this.clockFailed||!monotonic(now))throw Error("入力レベルの時刻または対象が不正です。");
    const next=checkedInputLevels(value,this.ownerId),prior=this.snapshot;
    if(prior&&next.revision<prior.revision)return false;
    if(this.reportedAt!==null&&now<this.reportedAt){this.clockFailed=true;throw Error("入力レベルの時計が逆行しました。入力確認を開き直してください。");}
    if(prior&&next.revision===prior.revision){
      if(JSON.stringify({...next,reportAgeMs:0})!==JSON.stringify({...prior,reportAgeMs:0})||next.reportAgeMs<this.reportedAge)throw Error("同じ入力レベルの版に異なる測定値があります。");
      this.reportedAge=next.reportAgeMs;this.reportedAt=now;
      return false;
    }
    this.snapshot=next;this.receivedAt=now;this.reportedAge=next.reportAgeMs;this.reportedAt=now;return true;
  }
  read(now:number):LevelReading{
    if(!monotonic(now)||this.lastReadAt!==null&&now<this.lastReadAt||this.receivedAt!==null&&now<this.receivedAt)this.clockFailed=true;
    if(this.clockFailed)return unavailableReading();
    this.lastReadAt=now;
    if(!this.snapshot||this.receivedAt===null)return unavailableReading();
    const age=Math.max(this.snapshot.reportAgeMs+now-this.receivedAt,this.reportedAge+now-(this.reportedAt??this.receivedAt));
    const wave=this.snapshot.waveform;
    return {microphone:visibleLevel(this.snapshot.microphone,age,0),system:visibleLevel(this.snapshot.system,age,0),
      waveform:wave&&{headMs:wave.elapsedMs,microphone:wave.microphone,system:wave.system}};
  }
}
