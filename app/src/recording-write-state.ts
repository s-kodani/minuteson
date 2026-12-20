export type WriteTrack={state:"written";frames:number;ageMs:number}|{state:"waiting"|"unavailable";frames:null;ageMs:null};
export type WriteSnapshot={schemaVersion:1;ownerId:string;revision:number;microphone:WriteTrack;system:WriteTrack};
const integer=(value:unknown,min=0)=>typeof value==="number"&&Number.isSafeInteger(value)&&value>=min;
const owner=(value:unknown)=>typeof value==="string"&&/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/u.test(value);
function record(value:unknown,keys:string[]){
  if(!value||typeof value!=="object"||Array.isArray(value)||Object.keys(value).sort().join("|")!==keys.slice().sort().join("|"))throw Error("書込み確認の形式が不正です。");
  return value as Record<string,unknown>;
}
function track(value:unknown):WriteTrack{
  const t=record(value,["state","frames","ageMs"]);
  if(t.state==="waiting"||t.state==="unavailable"){
    if(t.frames!==null||t.ageMs!==null)throw Error("未確認の書込みに保存済み値があります。");
    return {state:t.state,frames:null,ageMs:null};
  }
  if(t.state!=="written"||!integer(t.frames,1)||!integer(t.ageMs))throw Error("書込み確認の値が不正です。");
  return {state:"written",frames:t.frames as number,ageMs:t.ageMs as number};
}
export function checkedWrites(value:unknown,expectedOwner:string):WriteSnapshot{
  const r=record(value,["schemaVersion","ownerId","revision","microphone","system"]);
  if(r.schemaVersion!==1||!owner(r.ownerId)||r.ownerId!==expectedOwner||!integer(r.revision,1))throw Error("書込み確認する録音が一致しません。");
  return {schemaVersion:1,ownerId:r.ownerId as string,revision:r.revision as number,microphone:track(r.microphone),system:track(r.system)};
}
/** A checkpoint is written about every four seconds. */
const FRESH_WRITE_MS=6000;
/** How long writes may stay unconfirmed before the user is told. */
export const WRITE_ALERT_MS=15000;
/** Often enough to clear the warning soon after writing recovers. */
export const WRITE_READ_MS=3000;
/** A longer pause between looks (hidden window, sleep) is not counted. */
const UNOBSERVED_MS=8000;
/** One input is enough: an input that is disconnected gets no new audio while
 * the recording is still being saved. */
export const confirmsWrite=(value:WriteSnapshot)=>[value.microphone,value.system].some(t=>t.state==="written"&&t.ageMs<=FRESH_WRITE_MS);
/** Each response is judged on its own: a restarted recording helper counts its
 * revisions and frames from the start again. */
export class WriteWatch{
  private since:number;private seen:number;private problem=false;
  constructor(at:number){this.since=at;this.seen=at;}
  confirm(at:number){this.since=at;this.problem=false;}
  tick(at:number){
    if(at-this.seen>UNOBSERVED_MS)this.since=at;
    this.seen=at;
    if(at-this.since>=WRITE_ALERT_MS)this.problem=true;
    return this.problem;
  }
}
