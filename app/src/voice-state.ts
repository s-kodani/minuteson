export interface VoiceSample { id:string;modelHash:string;modelName:string|null;extractorVersion:string;sourceMeetingId:string|null;sourceAvailable:boolean;audioAvailable:boolean;audioStorageState:"ready"|"unavailable";startUs:number;endUs:number;createdAt:number }
export const voiceModelName=(sample:Pick<VoiceSample,"modelHash"|"modelName">)=>sample.modelName?.trim()||`モデル名不明（モデルID ${sample.modelHash.slice(0,8)}）`;
export const voicePersonModels=(person:Pick<VoicePerson,"samples">)=>[...new Set(person.samples.map(voiceModelName))].join(" / ")||"登録モデルなし";
export interface VoicePerson {id:string;name:string;version:number;samples:VoiceSample[]}
export interface VoiceModelOption {modelHash:string;label:string}
/** ボイス一覧の絞り込みの選択肢。登録済みの声のモデルを modelHash で区別し、表示名が重なるときだけモデルIDを添える。 */
export function voiceModelOptions(people:VoicePerson[]):VoiceModelOption[]{
  const names=new Map<string,string>();
  for(const sample of people.flatMap(p=>p.samples))names.set(sample.modelHash,voiceModelName(sample));
  const all=[...names];
  return all.map(([modelHash,name])=>({modelHash,label:all.filter(([,other])=>other===name).length>1?`${name}（${modelHash.slice(0,8)}）`:name}))
    .sort((a,b)=>a.label.localeCompare(b.label,"ja")||a.modelHash.localeCompare(b.modelHash));
}
/** modelHash が空ならすべて。区間の番号は、絞り込む前の番号のまま返す。 */
export function filterVoicePeople(people:VoicePerson[],modelHash:string){
  const views=people.map(person=>({person,samples:person.samples.map((sample,index)=>({sample,number:index+1})).filter(({sample})=>!modelHash||sample.modelHash===modelHash)}));
  return modelHash?views.filter(view=>view.samples.length):views;
}
/** 選んだモデルの声がなくなったら「すべてのモデル」（空）に戻す。 */
export const keepVoiceModel=(people:VoicePerson[],modelHash:string)=>people.some(p=>p.samples.some(s=>s.modelHash===modelHash))?modelHash:"";
export interface VoiceMatch {id:string;speakerId:string;personId:string|null;nameSnapshot:string;state:"candidate"|"automatic"|"confirmed"|"dismissed";similarity:number|null;modelHash:string}
export interface VoiceWindow {speakerId:string;trackId:string;startUs:number;endUs:number}
export interface VoiceCandidate extends VoiceWindow {utteranceId:string;text:string}
export interface VoiceContext {supported:boolean;analysisId:string;workingHash:string;bookHash:string;people:VoicePerson[];matches:VoiceMatch[];windows:VoiceWindow[];registrationCandidates:VoiceCandidate[]}
export const voiceWindowKey=(w:VoiceWindow)=>JSON.stringify([w.speakerId,w.trackId,w.startUs,w.endUs]);
export const initialVoiceSelection=(candidates:VoiceCandidate[])=>[...candidates].sort((a,b)=>(b.endUs-b.startUs)-(a.endUs-a.startUs)||a.startUs-b.startUs||a.trackId.localeCompare(b.trackId)||a.utteranceId.localeCompare(b.utteranceId)).slice(0,2).map(voiceWindowKey);
export function selectedVoiceWindows(candidates:VoiceCandidate[],speakerId:string,keys:string[]):VoiceWindow[]{
  if(keys.length<1||keys.length>2||new Set(keys).size!==keys.length)throw Error("登録区間を1〜2区間選んでください。");
  return keys.map(key=>{
    const c=candidates.find(w=>w.speakerId===speakerId&&voiceWindowKey(w)===key);
    if(!c)throw Error("登録候補が変更されています。区間を選び直してください。");
    return {speakerId:c.speakerId,trackId:c.trackId,startUs:c.startUs,endUs:c.endUs};
  });
}
export const voiceMatchLabel=(state:VoiceMatch["state"])=>({candidate:"候補",automatic:"自動識別",confirmed:"確認済み",dismissed:"対応を解除済み"})[state];
export function registrationName(name:string):string {const clean=name.trim();if(!clean||Array.from(clean).length>200||/[\u0000-\u001f\u007f]/.test(clean))throw Error("人物名を1〜200文字で入力してください。");return clean;}
export function voiceStartRequest(meetingId:string,context:VoiceContext,speakerId:string,personId:string|null,name:string,operationId:string,selectedKeys?:string[]){
  if(!context.supported)throw Error("この環境では声の登録・照合を利用できません。");
  if(!(selectedKeys===undefined?context.windows:context.registrationCandidates).some(w=>w.speakerId===speakerId))throw Error("登録に使える単独の発言がありません。");
  const selectedWindows=selectedKeys!==undefined?selectedVoiceWindows(context.registrationCandidates,speakerId,selectedKeys):undefined;
  if(personId&&!context.people.some(p=>p.id===personId))throw Error("追加登録する人物が見つかりません。");
  return {meetingId,operationId,analysisId:context.analysisId,workingHash:context.workingHash,bookHash:context.bookHash,speakerId,
    personId,personName:!personId?registrationName(name):null,...(selectedWindows?{selectedWindows}:{})};
}

export interface VoiceSamplePlaybackRequest {voiceSampleId:string;expectedStartUs:number;expectedEndUs:number}
