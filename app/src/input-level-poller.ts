import {invoke} from "./ipc.ts";
import {checkedInputLevels,InputLevelSession,unavailableReading,type LevelReading} from "./input-level-state.ts";
import {RecoverableRead,sharedClock,type RecoverableAnomaly} from "./recoverable-read.ts";
import {InputDiagnosticLog,type InputReadStage} from "./input-diagnostic-log.ts";
import {runWhileVisible} from "./page-visibility.ts";

// How often the level, waveform and write displays are refreshed.
export const DISPLAY_INTERVAL_MS=250;

export type LevelDisplay=LevelReading&{owner:string|null;revision:number|null};

export type InputLevelPollerOptions={
  owner:string;
  kind:"recording"|"test";
  windowLabel?:"main"|"recorder";
  mono?:()=>number;
  wall?:()=>number;
  onUpdate:(value:LevelDisplay)=>void;
  diagnostic?:InputDiagnosticLog;
  invoke?:()=>Promise<unknown>;
};

const sameLane=(a:{firstBin:number;bins:readonly (number|null)[]},b:{firstBin:number;bins:readonly (number|null)[]})=>a===b||a.firstBin===b.firstBin&&a.bins.length===b.bins.length&&a.bins.every((bin,index)=>bin===b.bins[index]);
// Nothing on screen differs: the same publication, still read the same way.
export function sameLevelDisplay(a:LevelDisplay,b:LevelDisplay):boolean{
  if(a.owner!==b.owner||a.revision!==b.revision||JSON.stringify(a.microphone)!==JSON.stringify(b.microphone)||JSON.stringify(a.system)!==JSON.stringify(b.system))return false;
  if(a.waveform===b.waveform)return true;
  return !!a.waveform&&!!b.waveform&&a.waveform.headMs===b.waveform.headMs&&sameLane(a.waveform.microphone,b.waveform.microphone)&&sameLane(a.waveform.system,b.waveform.system);
}

export function createInputLevelPoller(options:InputLevelPollerOptions):{tick:()=>void;resume:()=>void;dispose:()=>void}{
  const mono=options.mono??(()=>performance.now());
  const wall=options.wall??(()=>Date.now());
  const session=new InputLevelSession();
  const clock=sharedClock(mono(),wall());
  const stage:InputReadStage=options.kind==="recording"?"live-levels":"test-levels";
  const diagnostic=options.diagnostic??new InputDiagnosticLog();
  if(options.windowLabel)diagnostic.bindWindow(options.windowLabel);
  try{session.reset(options.owner);}catch{options.onUpdate({owner:options.owner,revision:null,...unavailableReading()});return {tick:()=>{},resume:()=>{},dispose:()=>{}};}
  const report=(kind:RecoverableAnomaly,detail:Record<string,unknown>)=>diagnostic.reportAnomaly(stage,options.owner,kind,detail);
  let shown:LevelDisplay|null=null;
  const paint=()=>{
    const view=poll.failed?unavailableReading():poll.read();
    const next={owner:options.owner,revision:poll.revision(),...view};
    // The same revision looks the same until its age makes it stale: skip the update.
    if(shown&&sameLevelDisplay(shown,next))return;
    shown=next;options.onUpdate(next);
  };
  const poll=new RecoverableRead<LevelReading>(options.owner,session,clock,{
    mono,wall,
    invoke:options.invoke??(()=>invoke(options.kind==="recording"?"get_recording_levels":"get_capture_test_levels",options.kind==="recording"?{sessionId:options.owner}:{runId:options.owner})),
    revision:value=>{try{const r=checkedInputLevels(value,options.owner);return {revision:r.revision,reportAgeMs:r.reportAgeMs};}catch{return null;}},
    onAnomaly:report,
    onAdopted:paint,
  });
  const tick=()=>{poll.advance();poll.poll();paint();};
  // Back from being hidden: read once and show that reply, not the old reading aged.
  const resume=()=>{poll.resume();poll.poll();};
  tick();
  return {tick,resume,dispose:()=>{poll.dispose();diagnostic.dispose();}};
}

export function startInputLevelPoller(options:InputLevelPollerOptions):()=>void{
  let live=true;
  const guarded:InputLevelPollerOptions={...options,onUpdate:value=>{if(live)options.onUpdate(value);}};
  const {tick,resume,dispose}=createInputLevelPoller(guarded);
  let first=true;
  const stopWatching=runWhileVisible(()=>{
    // The first start already ticked in createInputLevelPoller.
    if(first)first=false;else resume();
    const timer=window.setInterval(tick,DISPLAY_INTERVAL_MS);
    return()=>window.clearInterval(timer);
  });
  return()=>{live=false;stopWatching();dispose();};
}
