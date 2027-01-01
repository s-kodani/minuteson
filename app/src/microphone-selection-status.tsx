import {invoke,isTauri} from "./ipc.ts";
import {useEffect} from "react";
import {checkedMicrophoneSelectionStatus,type MicrophoneSelectionStatus} from "./microphone-selection-state";
import {runWhileVisible} from "./page-visibility";
import { useStableState } from "./stable-state";

export function useRecordingMicrophoneSelection(owner:string|null):MicrophoneSelectionStatus|null{
  const [status,setStatus]=useStableState<MicrophoneSelectionStatus|null>(null);
  useEffect(()=>{
    setStatus(null);
    if(!owner||!isTauri())return;
    let disposed=false,inFlight=false,lastSuccess=0,lastRevision=0,lastRequestRevision=0;
    const poll=async()=>{
      if(disposed||inFlight)return;
      inFlight=true;
      try{
        const next=checkedMicrophoneSelectionStatus(await invoke("get_recording_microphone_selection",{sessionId:owner}),owner);
        if(disposed||next.revision<lastRevision||next.requestRevision<lastRequestRevision)return;
        lastSuccess=performance.now();lastRevision=next.revision;lastRequestRevision=next.requestRevision;
        setStatus(current=>current?.revision===next.revision?current:next);
      }catch{
        if(!disposed&&performance.now()-lastSuccess>1000)setStatus(null);
      }finally{inFlight=false;}
    };
    // A hidden window does not poll; coming back reads once at once.
    const stopWatching=runWhileVisible(()=>{
      void poll();const timer=window.setInterval(()=>void poll(),500);
      return()=>window.clearInterval(timer);
    });
    return()=>{disposed=true;stopWatching();};
  },[owner]);
  return status?.ownerId===owner?status:null;
}
