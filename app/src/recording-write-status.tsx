import {useEffect,useState} from "react";
import {invoke,isTauri} from "./ipc.ts";
import {runWhileVisible} from "./page-visibility";
import {checkedWrites,confirmsWrite,WriteWatch,WRITE_READ_MS} from "./recording-write-state";

/** Saving normally shows nothing. True only while the writes of `owner`'s
 * recording stay unconfirmed. */
export function useRecordingWriteProblem(owner:string|null){
  const [problem,setProblem]=useState<string|null>(null);
  useEffect(()=>{
    setProblem(null);
    if(!owner||!isTauri())return;
    let disposed=false,inFlight=false;
    const watch=new WriteWatch(performance.now());
    const read=async()=>{
      if(disposed||inFlight)return;
      inFlight=true;
      try{
        const value=checkedWrites(await invoke("get_recording_writes",{sessionId:owner}),owner);
        if(!disposed&&confirmsWrite(value)){watch.confirm(performance.now());setProblem(null);}
      }catch{/* A failed read confirms nothing. */}finally{inFlight=false;}
    };
    // A read that never returns must not stop the clock.
    const look=()=>{if(watch.tick(performance.now()))setProblem(owner);void read();};
    // Hidden windows do not ask; the watch does not count that time.
    const stopWatching=runWhileVisible(()=>{
      look();const timer=window.setInterval(look,WRITE_READ_MS);
      return()=>window.clearInterval(timer);
    });
    return()=>{disposed=true;stopWatching();};
  },[owner]);
  return !!owner&&problem===owner;
}
