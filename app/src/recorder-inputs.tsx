import {useEffect,useRef,useState} from "react";
import {useRecordingLevels} from "./input-levels";
import type {VisibleLevel,WaveformView} from "./input-level-state";
import {RecordingInputStatus} from "./recording-input-status";
import type {InputKind} from "./recording-input-state";
import {RecorderWaveformHead,RecorderWaveformHistory,waveformBars,type WaveformSlot} from "./recorder-waveform-state";

function SourceIcon({input}:{input:InputKind}){
  return <svg className="mini-source-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    {input==="microphone"?<><rect x="9" y="2" width="6" height="13" rx="3"/><path d="M5 10v2a7 7 0 0 0 14 0v-2M12 19v3M8 22h8"/></>:<><rect x="2" y="3" width="20" height="14" rx="1.5"/><path d="M12 17v5M7 22h10"/></>}
  </svg>;
}

const noSlots:readonly WaveformSlot[]=[];

// Bars come only from the saved-audio bins; the connection status is shown by
// the indicator beside them and never hides or adds a bar.
function Waveform({input,level,waveform,label}:{input:InputKind;level:VisibleLevel;waveform:WaveformView|null;label:string}){
  const history=useRef(new RecorderWaveformHistory()),head=useRef(new RecorderWaveformHead());
  const [slots,setSlots]=useState(noSlots);
  // Each telemetry paint delivers new objects; the time axis moves only when a publication arrives.
  useEffect(()=>{
    if(waveform)history.current.merge(waveform[input]);
    const headMs=head.current.read(waveform?.headMs??null);
    setSlots(headMs===null?noSlots:history.current.slots(headMs));
  },[input,level,waveform]);
  // The right-most bin describes the input while its publication is current. The bars hold
  // still when updates stop, so an expired or failed read must not keep describing them as live input.
  const right=level.state==="stale"||level.state==="unavailable"?undefined:slots.at(-1);
  const status=right==="quiet"||right===0?"無音":typeof right==="number"?"入力中"
    :level.state==="measured"?(level.peak===0?"無音":"入力中"):{quiet:"無音",waiting:"音声未受信",unavailable:"確認不可",stale:"更新なし"}[level.state];
  return <span className="mini-waveform" data-level-state={level.state} role="img" aria-label={`${label}の音声波形：${status}`} title={`${label}：${status}`}>
    <svg viewBox="0 0 256 36" preserveAspectRatio="none" aria-hidden="true">
      <path className="mini-waveform-baseline" d="M2 18H254"/>
      {slots.map((slot,i)=>{
        // No saved audio for this bin: draw nothing.
        if(slot===null)return null;
        // Square-root scaling keeps quiet input visible; zero and silence remain flat.
        const half=Math.max(1,Math.sqrt(slot==="quiet"?0:slot)*16),x=2+(waveformBars-slots.length+i)*4;
        return <line key={i} x1={x} x2={x} y1={18-half} y2={18+half}/>;
      })}
    </svg>
  </span>;
}

function SourceRow({owner,input,level,waveform}:{owner:string|null;input:InputKind;level:VisibleLevel;waveform:WaveformView|null}){
  const label=input==="microphone"?"マイク":"PC音声";
  return <div className="mini-source-row" data-source={input}>
    <span className="mini-source-name" role="img" aria-label={label} title={label}><SourceIcon input={input}/></span>
    <RecordingInputStatus owner={owner} input={input} indicator/>
    <Waveform key={owner??"inactive"} input={input} level={level} waveform={waveform} label={label}/>
  </div>;
}

export function RecorderInputs({owner}:{owner:string|null}){
  const levels=useRecordingLevels(owner,"recorder");
  return <div className="mini-inputs" aria-label="音声入力">
    <SourceRow owner={owner} input="microphone" level={levels.microphone} waveform={levels.waveform}/>
    <SourceRow owner={owner} input="system" level={levels.system} waveform={levels.waveform}/>
  </div>;
}
