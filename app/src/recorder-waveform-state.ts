import type {WaveformLane} from "./input-level-state";

export const waveformBars=64,waveformBinMs=250,waveformDisplayDelayMs=1000;
export type WaveformSlot=number|"quiet"|null;
const retainedBins=120;
const none:readonly WaveformSlot[]=[];

// Bars are the recorder's confirmed bins, kept by bin number: a publication that
// arrives late fills its own position, and nothing is interpolated or invented.
export class RecorderWaveformHistory {
  private bins=new Map<number,number|null>();
  // One past the newest bin number received.
  private end=0;
  private shown=none;
  merge(lane:WaveformLane):void{
    lane.bins.forEach((value,i)=>{
      // A confirmed bin never changes; the native reader rejects publications that disagree.
      if(!this.bins.has(lane.firstBin+i))this.bins.set(lane.firstBin+i,value);
    });
    if(lane.bins.length)this.end=Math.max(this.end,lane.firstBin+lane.bins.length);
    for(const bin of this.bins.keys())if(bin<this.end-retainedBins)this.bins.delete(bin);
  }
  // Oldest first, ending one display delay behind the recorder time `headMs`.
  // The same array is returned while nothing visible changes.
  slots(headMs:number):readonly WaveformSlot[]{
    const last=Math.floor((headMs-waveformDisplayDelayMs)/waveformBinMs)-1;
    const next=Number.isFinite(last)&&last>=0?Array.from({length:waveformBars},(_,i)=>this.slot(last-waveformBars+1+i)):none;
    if(next.length!==this.shown.length||next.some((value,i)=>value!==this.shown[i]))this.shown=next;
    return this.shown;
  }
  private slot(bin:number):WaveformSlot{
    const value=this.bins.get(bin);
    return value===undefined||value===null?null:value===-1?"quiet":value/1000;
  }
}

// The recorder time to draw at each paint. While reads fail it keeps moving from
// the last publication on this window's clocks (the wall clock also covers sleep),
// so old bars scroll away from the right edge. A reversed clock drops only this
// time mapping; the next publication rebuilds it.
export class RecorderWaveformHead {
  private anchor:{headMs:number;mono:number;wall:number}|null=null;
  private clock={mono:0,wall:0};
  read(headMs:number|null,mono:number,wall:number):number|null{
    if(headMs!==null)this.anchor={headMs,mono,wall};
    else if(!(mono>=this.clock.mono&&wall>=this.clock.wall))this.anchor=null;
    this.clock={mono,wall};
    const anchor=this.anchor;
    return anchor&&anchor.headMs+Math.max(mono-anchor.mono,wall-anchor.wall);
  }
}
