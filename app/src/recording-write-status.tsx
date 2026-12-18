import { InfoPopover } from "./info-popover";
import {invoke,isTauri} from "./ipc.ts";
import {useEffect,useState} from "react";
import {InputLevelClock} from "./input-level-state";
import {WriteSession,type VisibleWrite} from "./recording-write-state";
import {runWhileVisible} from "./page-visibility";
import {DISPLAY_INTERVAL_MS} from "./input-level-poller";
const unknown=()=>({microphone:{state:"unavailable"} as VisibleWrite,system:{state:"unavailable"} as VisibleWrite});
// What the text shows: the state, and for a write its tenths of a second.
const shown=(value:VisibleWrite)=>value.state==="written"?`written:${value.frames}:${Math.round(value.ageMs/100)}`:value.state;
const sameWrites=(a:{owner:string|null;microphone:VisibleWrite;system:VisibleWrite},b:{owner:string|null;microphone:VisibleWrite;system:VisibleWrite})=>a.owner===b.owner&&shown(a.microphone)===shown(b.microphone)&&shown(a.system)===shown(b.system);
export function useRecordingWrites(owner:string|null){
  const [view,setView]=useState(()=>({owner:null as string|null,...unknown()}));
  useEffect(()=>{
    let disposed=false,inFlight=false,failed=true;const session=new WriteSession(),clock=new InputLevelClock(performance.now(),Date.now());
    setView({owner,...unknown()});try{session.reset(owner);}catch{return;}if(!owner||!isTauri())return;
    const now=()=>clock.read(performance.now(),Date.now());
    // Nothing to redraw while the text would read the same.
    let lastShown:ReturnType<typeof unknown>&{owner:string|null}|null=null;
    const paint=()=>{
      if(disposed)return;
      const next={owner,...(failed?unknown():session.read(now()))};
      if(lastShown&&sameWrites(lastShown,next))return;
      lastShown=next;setView(next);
    };
    const poll=async()=>{if(disposed||inFlight)return;inFlight=true;const requestedAt=now();
      try{const value=await invoke("get_recording_writes",{sessionId:owner});if(!disposed){session.accept(value,requestedAt);failed=false;}}
      catch{if(!disposed)failed=true;}finally{inFlight=false;paint();}
    };
    // Hidden windows do not poll or paint; coming back reads once at once.
    const stopWatching=runWhileVisible(()=>{
      void poll();const painting=window.setInterval(paint,DISPLAY_INTERVAL_MS),polling=window.setInterval(()=>void poll(),500);
      return()=>{window.clearInterval(painting);window.clearInterval(polling);};
    });
    return()=>{disposed=true;stopWatching();};
  },[owner]);
  return view.owner===owner?view:unknown();
}
function label(value:VisibleWrite){
  if(value.state==="written")return `書込み確認: ${(value.ageMs/1000).toFixed(1)}秒前`;
  return {waiting:"書込み待ち",unavailable:"書込みを確認できません",stale:"書込みの更新を確認できません"}[value.state];
}
export function RecordingWriteValue({value}:{value:VisibleWrite}){
  return <span data-write-state={value.state}>{label(value)}</span>;
}
export function RecordingWriteStatus({view}:{view:ReturnType<typeof useRecordingWrites>}){
  const confirmed=view.microphone.state==="written"&&view.system.state==="written";
  return <section aria-label="録音の書込み" className="recording-write-status" data-confirmed={confirmed}>
    <div className="heading-with-info"><p role="status">{confirmed?"この端末に保存中":"音声の書込みを確認しています"}</p><InfoPopover label="録音の書込み">約4秒ごとに確定する音声の書込みを確認しています。入力レベルや接続状態だけでは保存中と表示しません。録音の保存完了は停止後に確認します。保存先の応答が遅い間は音声を最大120秒分までメモリで待機させます。電源断などの異常終了では未確定の音声が失われる場合があります。</InfoPopover></div>
  </section>;
}
