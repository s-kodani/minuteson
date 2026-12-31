import { ErrorNotice } from "./toast";
import { InfoPopover } from "./info-popover";
import { ScreenInfo } from "./screen-info";
import {invoke,isTauri} from "./ipc.ts";
import {listen} from "@tauri-apps/api/event";
import {IconButton} from "./action-icon";
import {useTranscriptAudio} from "./transcript-audio";
import {stopAllPlayback} from "./playback-barrier";
import {useEffect,useRef,useState} from "react";
import {CommonModal} from "./common-modal";
import {useActionConfirmation} from "./confirmation-service";
import {flushPendingEdits} from "./draft-save";
import {voiceJobKinds} from "./job-kinds.ts";
import {voiceMatchLabel,voiceStartRequest,voiceWindowKey,initialVoiceSelection,voiceModelName,voicePersonModels,voiceModelOptions,filterVoicePeople,keepVoiceModel,type VoiceContext,type VoicePerson,type VoiceWindow} from "./voice-state";
import type {Speaker} from "./transcript-state";
import type {AnalysisJob} from "./analysis-state";
import "./voice.css";
import { useStableState } from "./stable-state";
import { isActiveJobState, isStoppedJobState } from "./job-states.ts";

type VoiceJob=AnalysisJob&{meetingId:string;operationId:string};
/** 一時停止や中断ではなく、処理が進むのを待っている状態。 */
const inProgress=(state:string)=>isActiveJobState(state)&&!isStoppedJobState(state);

/** 話者一覧の印、話者のモーダルの「声」、登録モーダルが共有する状態。
 * モーダルを閉じても受付の確認と完了の反映が続くように、呼び出し元の画面が持つ。
 * revision が null の間（話者一覧がないとき）は読まない。定期照会はせず、版の変化と処理の終了で読み直す。 */
export function useSpeakerVoice({meetingId,revision,visible,locked,beforeOperation,onChanged,onPlay}:{meetingId:string;revision:string|null;visible:boolean;locked:boolean;beforeOperation:()=>Promise<void>;onChanged:()=>Promise<void>;onPlay:(window:VoiceWindow)=>Promise<void>}){
  const [context,setContext]=useState<VoiceContext|null>(null),[error,setError]=useStableState(""),[busy,setBusy]=useState(false);
  const [enrolling,setEnrolling]=useState<string|null>(null),[name,setName]=useState(""),[person,setPerson]=useState("");
  const [runningJobs,setRunningJobs]=useStableState<string[]>([]);
  const [selected,setSelected]=useState<string[]>([]),[page,setPage]=useState(0),[needsReview,setNeedsReview]=useState(false),[refreshing,setRefreshing]=useState(false);
  const selection=useRef(selected);selection.current=selected;
  const enrollingRef=useRef(enrolling);enrollingRef.current=enrolling;
  const refreshSequence=useRef(0);
  const pending=useRef<ReturnType<typeof voiceStartRequest>|null>(null),active=useRef(true),inFlight=useRef(false);
  const latest=useRef(onChanged);latest.current=onChanged;
  const opener=useRef<HTMLElement|null>(null);
  const refresh=async()=>{
    const sequence=++refreshSequence.current;setRefreshing(true);
    try {
      const [next,all]=await Promise.all([invoke<VoiceContext>("get_voice_context",{meetingId}),invoke<VoiceJob[]>("get_analysis_jobs",{meetingId})]);
      if(active.current&&sequence===refreshSequence.current){
        if(!pending.current)setContext(next);
        setRunningJobs(all.filter(j=>voiceJobKinds.includes(j.kind)&&inProgress(j.state)).map(j=>j.id));
        const valid=new Set((next.registrationCandidates??[]).filter(w=>w.speakerId===enrollingRef.current).map(voiceWindowKey));
        if(!pending.current&&enrollingRef.current&&selection.current.some(key=>!valid.has(key))){setSelected(keys=>keys.filter(key=>valid.has(key)));setNeedsReview(true);setPage(0);}
      }
      return next;
    } catch(cause) {
      if(active.current&&sequence===refreshSequence.current){if(!pending.current)setContext(null);setError(String(cause));}
      throw cause;
    } finally {if(active.current&&sequence===refreshSequence.current)setRefreshing(false);}
  };
  const latestRefresh=useRef(refresh);latestRefresh.current=refresh;
  useEffect(()=>{active.current=true;return()=>{active.current=false;};},[]);
  useEffect(()=>{
    if(revision===null||!isTauri())return;
    void refresh().catch(()=>{});
  },[meetingId,revision]);
  useEffect(()=>{
    if(!isTauri())return;
    let disposed=false;
    const subscription=listen<VoiceJob>("analysis-job-changed",({payload:job})=>{
      if(disposed||job.meetingId!==meetingId||!voiceJobKinds.includes(job.kind))return;
      const running=inProgress(job.state);
      setRunningJobs(ids=>running?(ids.includes(job.id)?ids:[...ids,job.id]):ids.filter(id=>id!==job.id));
      if(job.state==="succeeded")void latest.current().then(()=>latestRefresh.current()).catch(c=>{if(active.current)setError(String(c));});
    });
    return()=>{disposed=true;void subscription.then(unlisten=>unlisten());};
  },[meetingId]);
  const run=async(action:()=>Promise<void>)=>{if(inFlight.current||locked)return;inFlight.current=true;setBusy(true);setError("");try{await action();}catch(c){if(active.current)setError(String(c));}finally{inFlight.current=false;if(active.current)setBusy(false);}};
  const prepare=async()=>{await beforeOperation();return refresh();};
  const start=async(speakerId:string)=>{
    if(needsReview&&!pending.current)throw Error("登録候補が変更されています。区間を確認してください。");
    const c=pending.current?context!:await prepare();
    const request=pending.current??voiceStartRequest(meetingId,c,speakerId,person||null,name,crypto.randomUUID(),selected);pending.current=request;
    const response=await invoke<{state:"accepted";job:VoiceJob}|{state:"rejected";message:string}>("start_voice_job",{request});
    if(response.state==="rejected") {pending.current=null;await refresh();throw Error(response.message);}
    const job=response.job;
    if(job.operationId!==request.operationId||job.kind!=="voice_registration")throw Error("声の処理の受付結果が一致しません。「登録できたか確認」を押してください。");
    pending.current=null;setEnrolling(null);await refresh();
  };
  const enroll=(speakerId:string,personName:string,target:HTMLElement,personId:string|null=null)=>{opener.current=target;void run(async()=>{const fresh=await prepare();setPerson(personId&&fresh.people.some(p=>p.id===personId)?personId:"");setName(personName);setSelected(initialVoiceSelection(fresh.registrationCandidates.filter(w=>w.speakerId===speakerId)));setPage(0);setNeedsReview(false);setEnrolling(speakerId);});};
  const choosePerson=(matchId:string,personId:string)=>setContext(c=>c&&({...c,matches:c.matches.map(m=>m.id===matchId?{...m,personId}:m)}));
  const decide=(speakerId:string,personId:string|null)=>void run(async()=>{await beforeOperation();const fresh=await refresh();await invoke("decide_voice_match",{meetingId,analysisId:fresh.analysisId,speakerId,personId,expectedWorkingHash:fresh.workingHash});await onChanged();await refresh();});
  const resend=()=>void run(()=>start(pending.current!.speakerId!));
  // 話者のモーダルを開くとき：前の操作のエラーを出し直さず、登録した人物の変更を読み直す。
  const reopen=()=>{setError("");if(isTauri())void refresh().catch(()=>{});};
  const disabled=locked||busy||refreshing;
  const candidates=(context?.registrationCandidates??[]).filter(w=>w.speakerId===enrolling);
  const pageCount=Math.max(1,Math.ceil(candidates.length/20));
  const currentPage=Math.min(page,pageCount-1);
  const time=(us:number)=>{const ms=Math.floor(us/1000);return `${Math.floor(ms/60000)}:${(ms%60000/1000).toFixed(3).padStart(6,"0")}`;};
  const running=runningJobs.length>0;
  const hasCandidate=(speakerId:string)=>!!context?.matches.some(m=>m.speakerId===speakerId&&m.state==="candidate");
  const dialog=
    <CommonModal className="voice-dialog voice-enrollment-dialog" nested open={visible&&!!enrolling} blocked={disabled} onDismiss={()=>setEnrolling(null)} restoreTarget={()=>opener.current} aria-label="声を人物として登録">
      <div className="heading-with-info"><h2>声を人物として登録</h2><InfoPopover label="声を人物として登録"><p>現在の話者に割り当てた発言から、登録する音声を1〜2区間選んでください。</p><p>1秒以上の単独音声を候補にしています。30秒を超える区間は中央の30秒を使います。</p></InfoPopover></div>
      <p>選択した区間の音声はボイス登録用に保存します。元の会議を削除しても残ります。</p>
      <label>登録先<select value={person} disabled={disabled||!!pending.current} onChange={e=>setPerson(e.target.value)}><option value="">新しい人物</option>{context?.people.map(p=><option value={p.id} key={p.id}>{p.name}（{p.id.slice(0,6)}）</option>)}</select></label>
      {!person&&<label>人物名<input maxLength={200} value={name} disabled={disabled||!!pending.current} onChange={e=>setName(e.target.value)} /></label>}
      <p>選んだ区間を使い、この会議の話者にも人物名を適用します。元の会議・音声を削除しても、登録した声は残ります。</p>
      <p role="status">{selected.length} / 2区間を選択 · 候補{candidates.length}件</p>
      {needsReview&&<div role="alert"><p>登録候補が変更されました。区間を選び直すか、残った選択を確認してください。</p><button className="small-secondary" disabled={disabled||!!pending.current||!selected.length} onClick={()=>setNeedsReview(false)}>選択区間を確認しました</button></div>}
      {!context?<p>登録候補を取得できません。画面を開き直して確認してください。</p>:!candidates.length&&<p>登録できる1秒以上の単独音声がありません。</p>}
      <div className="voice-enrollment-windows">{candidates.slice(currentPage*20,(currentPage+1)*20).map((w,index)=>{
        const key=voiceWindowKey(w),checked=selected.includes(key),number=currentPage*20+index+1;
        return <div className="voice-enrollment-window" key={key}>
          <label><input type="checkbox" checked={checked} disabled={disabled||!!pending.current||(!checked&&selected.length>=2)} onChange={()=>{setSelected(keys=>checked?keys.filter(k=>k!==key):[...keys,key]);setNeedsReview(false);}} /><span>候補{number}：{time(w.startUs)}〜{time(w.endUs)}（{((w.endUs-w.startUs)/1e6).toFixed(3)}秒）</span></label>
          <p className="voice-candidate-text">{w.text}</p>
          <button className="small-secondary" disabled={disabled} aria-label={`候補${number}の登録区間を再生して確認`} onClick={()=>void run(()=>onPlay(w))}>登録区間を再生して確認</button>
        </div>;
      })}</div>
      {pageCount>1&&<nav className="voice-candidate-pages" aria-label="登録候補のページ"><IconButton label="前の20件" icon="previous" className="small-secondary" disabled={disabled||currentPage===0} onClick={()=>setPage(currentPage-1)} /><span>{currentPage+1} / {pageCount}</span><IconButton label="次の20件" icon="next" className="small-secondary" disabled={disabled||currentPage===pageCount-1} onClick={()=>setPage(currentPage+1)} /></nav>}
      {running&&!pending.current&&<p role="status">声の処理中です。完了後に登録できます。</p>}
      <button disabled={disabled||(!pending.current&&(running||!selected.length||needsReview||(!person&&!name.trim())))} onClick={()=>void run(()=>start(enrolling!))}>{pending.current?"登録できたか確認":"声を登録"}</button>
      <ErrorNotice scope="voice" type="VoicePanel-operation" active={!!enrolling&&!!error}>{error}</ErrorNotice>
    </CommonModal>;
  return {context,error,busy,disabled,locked,refreshing,running,pending:!!pending.current,dialog,hasCandidate,enroll,choosePerson,decide,resend,reopen};
}

export function SpeakerVoiceSection({voice,speaker,personName}:{voice:ReturnType<typeof useSpeakerVoice>;speaker:Speaker;personName:string}){
  const {context,busy,disabled,locked,refreshing,running,pending}=voice;
  const match=context?.matches.find(m=>m.speakerId===speaker.id);
  // 照合結果がない・対応を解除した話者は、画面の中だけで人物を選ぶ。照合結果が変わったら選び直す。
  const linkKey=`${speaker.id}:${match?.id??""}:${match?.state??""}`;
  const [picked,setPicked]=useState({key:"",personId:""});
  if(context&&!context.supported)return null;
  const people=context?.people??[];
  const linked=!!match&&match.state!=="dismissed";
  const selected=linked?match.personId??"":picked.key===linkKey&&people.some(p=>p.id===picked.personId)?picked.personId:"";
  // 登録した人物がいなければ選択欄は出さない。照合結果がある話者は、これまでどおり出す。
  const choosable=linked||people.length>0;
  const eligible=!!context?.registrationCandidates?.some(w=>w.speakerId===speaker.id);
  // 人物を選んでいるときは、その人物に声を追加する。
  const chosen=selected||null;
  const choose=(personId:string)=>{if(linked)voice.choosePerson(match.id,personId);else setPicked({key:linkKey,personId});};
  return <section className="speaker-card speaker-voice" aria-label="声">
    <div className="heading-with-info"><h3>声</h3><InfoPopover lazy label="声"><p>会議の声を人物として登録すると、以降の解析で照合します。名前の変更だけでは声を登録しません。</p><p>モデルによっては、照合した名前を確定せず候補として表示します。</p></InfoPopover></div>
    {/* 照合の結果を選択欄の上に出し、操作のボタンは選択欄の下に1行で並べる。 */}
    {(match||choosable)&&<div className="speaker-voice-match">{match&&<span>{voiceMatchLabel(match.state)}{linked?`：${match.nameSnapshot}`:""}</span>}
      {choosable&&<select aria-label={`${speaker.displayName||speaker.label}に対応する人物`} disabled={disabled} value={selected} onChange={event=>choose(event.target.value)}><option value="">人物を選択</option>{people.map(p=><option key={p.id} value={p.id}>{p.name}（{p.id.slice(0,6)}）</option>)}</select>}
    </div>}
    <div className="speaker-voice-actions">
      {choosable&&<button type="button" disabled={disabled||!chosen} onClick={()=>voice.decide(speaker.id,chosen)}>名前を適用</button>}
      {linked&&<button type="button" className="stop-button" disabled={disabled} onClick={()=>voice.decide(speaker.id,null)}>対応を解除</button>}
      <button type="button" className="small-secondary" aria-describedby="speaker-voice-reason" disabled={disabled||running||pending||!eligible} onClick={event=>voice.enroll(speaker.id,personName,event.currentTarget,chosen)}>{chosen?"声を追加":"声を登録"}</button>
    </div>
    <small id="speaker-voice-reason" className="voice-registration-reason">{running?"声の処理中です。完了後に登録できます。":pending?"受付結果を確認してください。":refreshing?"登録候補を確認中です。":!context?"登録候補を取得できません。話者の編集を開き直してください。":!eligible?"登録できる1秒以上の単独音声がありません。":locked?"編集中の操作を完了し、保存状態を確認してください。":busy?"操作の完了をお待ちください。":""}</small>
    {pending&&<button type="button" className="small-secondary" disabled={disabled} onClick={voice.resend}>登録できたか確認</button>}
    <ErrorNotice scope="voice" type="VoicePanel-operation" active={!!(voice.error)}>{voice.error}</ErrorNotice>
  </section>;
}

export function VoicePeopleSettings({locked=false,standalone=false}:{locked?:boolean;standalone?:boolean}){
  const [open,setOpen]=useState(standalone),[people,setPeople]=useState<VoicePerson[]>([]),[error,setError]=useState(""),[busy,setBusy]=useState(false),[loaded,setLoaded]=useState(false),[editing,setEditing]=useState<VoicePerson|null>(null),[name,setName]=useState(""),[deleting,setDeleting]=useState<VoicePerson|null>(null);
  const opener=useRef<HTMLElement|null>(null),inFlight=useRef(false),active=useRef(true);
  const [cleanupPending,setCleanupPending]=useState(false);
  // 絞り込みのモデル。空は「すべてのモデル」。保存せず、画面を離れると戻る。
  const [model,setModel]=useState("");
  // 登録音声の一覧を開いている人物。
  const [detailId,setDetailId]=useState<string|null>(null);
  const audio=useTranscriptAudio("voice-library",locked,{inline:true,scope:"voice"});
  const confirm=useActionConfirmation(locked||busy);
  useEffect(()=>{active.current=true;return()=>{active.current=false;};},[]);
  const load=async()=>{const [next,audioState]=await Promise.all([invoke<VoicePerson[]>("get_voice_people"),invoke<{cleanupPending:boolean}>("get_voice_audio_storage_state")]);if(!audioState||typeof audioState.cleanupPending!=="boolean")throw Error("登録音声の保存状態を確認できません。");if(active.current){if(audio.selected&&!next.some(p=>p.samples.some(s=>s.id===audio.selected&&s.audioAvailable)))audio.clear();setPeople(next);setModel(current=>keepVoiceModel(next,current));setDetailId(current=>next.some(p=>p.id===current)?current:null);setCleanupPending(audioState.cleanupPending);setLoaded(true);}};
  const run=async(action:()=>Promise<void>)=>{if(locked||inFlight.current)return;inFlight.current=true;setBusy(true);setError("");try{await flushPendingEdits();try{await action();}finally{await load();}}catch(c){if(active.current)setError(String(c));}finally{inFlight.current=false;if(active.current)setBusy(false);}};
  const refresh=useRef(()=>run(async()=>{}));refresh.current=()=>run(async()=>{});
  useEffect(()=>{
    if(!open||locked)return;
    if(!isTauri()){setError("登録した声はデスクトップアプリで確認できます。");return;}
    void refresh.current();
    const subscription=listen("voice-identity-changed",()=>void refresh.current());
    return()=>{void subscription.then(unlisten=>unlisten());};
  },[open,locked]);
  const manage=async(p:VoicePerson,name:string|null,sampleId:string|null)=>{
    if(name===null){audio.clear();await stopAllPlayback();}
    const receipt=await invoke<{audioCleanupPending:boolean;audioCleanupError:string|null}>("manage_voice_person",{personId:p.id,expectedVersion:p.version,name,sampleId});
    if(receipt?.audioCleanupPending){setCleanupPending(true);setError(`登録は削除しましたが、音声ファイルの削除が完了していません。${receipt.audioCleanupError??""}`);}
  };
  const shown=filterVoicePeople(people,model);
  // 一覧と同じ絞り込みと番号。声をすべて削除した人物も、閉じるまで表示する。
  const detail=people.find(p=>p.id===detailId),detailSamples=detail?filterVoicePeople([detail],model)[0]?.samples??[]:[];
  const closeDetail=()=>{audio.clear();setDetailId(null);};
  const removeSample=async(p:VoicePerson,sampleId:string,number:number,button:HTMLElement)=>{
    // WebKit はクリックでボタンにフォーカスを移さないため、戻り先を明示する。
    const outcome=await confirm({opener:button,title:"この声を削除",target:`「${p.name}」の登録区間${number}`,message:"この区間の登録音声を削除します。今後の照合には使われません。人物の登録は残ります。",confirmLabel:"この声を削除",action:async()=>{}});
    if(outcome==="completed")await run(()=>manage(p,null,sampleId));
  };
  const helpBody=<><p>声を登録した人物と、登録に使った音声を確認できます。</p><p>登録区間の音声と声の特徴量はこの端末内に保存し、バックアップにも含めます。元の会議や会議音声を削除しても登録音声は残ります。削除しても過去の会議に付けた名前は残ります。異なるモデルで登録した声は照合に使いません。モデル変更後は、会議から声を追加登録してください。</p></>;
  const help=<InfoPopover label="登録した話者">{helpBody}</InfoPopover>;
  const content=<>
    <div className="voice-library-actions"><label>モデル<select value={model} disabled={locked||busy} onChange={e=>setModel(e.target.value)}><option value="">すべてのモデル</option>{voiceModelOptions(people).map(o=><option value={o.modelHash} key={o.modelHash}>{o.label}</option>)}</select></label><span>{loaded?`${shown.length}人` : busy?"読み込み中…":""}</span><IconButton label="ボイス一覧を再読込" icon="refresh" disabled={locked||busy} onClick={()=>void run(async()=>{})}/></div>
    {cleanupPending&&<div className="voice-audio-recovery" role="status"><p>登録音声の削除が完了していません。</p><button className="small-secondary" disabled={locked||busy} onClick={()=>void run(async()=>{await invoke<void>("retry_voice_audio_storage");})}>再試行</button></div>}
    {loaded&&!people.length&&!error&&<p>登録した話者はいません。</p>}
    {!!people.length&&!shown.length&&<p>このモデルで登録した声はありません。</p>}
    {!!shown.length&&<div className="voice-people">{shown.map(({person:p})=><section className="voice-person" key={p.id} aria-label={p.name}>
      <span className="voice-person-name"><strong title={p.name}>{p.name}</strong><IconButton label="名前を変更" icon="edit" disabled={locked||busy} onClick={e=>{opener.current=e.currentTarget;setEditing(p);setName(p.name);}}/></span>
      <small className="voice-person-models" title={voicePersonModels(p)}>{p.samples.length?`登録モデル ${voicePersonModels(p)}`:"登録モデルなし"}</small>
      <IconButton label="登録音声の一覧" icon="list" disabled={locked||busy} onClick={e=>{opener.current=e.currentTarget;setDetailId(p.id);}}/>
      <IconButton label="人物と声を削除" icon="trash" disabled={locked||busy} onClick={e=>{opener.current=e.currentTarget;setDeleting(p);}}/>
    </section>)}</div>}
    <ErrorNotice scope="voice" type="VoicePeopleSettings-operation" active={!!(error)}>{error}</ErrorNotice>
  </>;
  return <section className={standalone?"voice-library":"voice-settings"} aria-label={standalone?"ボイス一覧":undefined}>
    {standalone?<><ScreenInfo label="ボイス一覧">{helpBody}</ScreenInfo>{content}</>:<details onToggle={e=>{setOpen(e.currentTarget.open);if(!e.currentTarget.open)audio.clear();}}><summary>登録した話者</summary>{open&&<><div className="heading-with-info"><h3>登録した話者</h3>{help}</div>{content}</>}</details>}
    <CommonModal className="voice-dialog voice-samples-dialog" open={!!detail} blocked={locked||busy} onDismiss={closeDetail} dismissLabel="閉じる" dismissText="登録音声の一覧を閉じる" restoreTarget={()=>opener.current} aria-label="登録音声の一覧">
      <h2>「{detail?.name}」の登録音声</h2>
      <p className="voice-samples-summary">人物ID {detail?.id.slice(0,8)} · {detail?.samples.length}区間</p>
      {!detailSamples.length&&<p>登録音声はありません。</p>}
      {!!detailSamples.length&&<div>{detailSamples.map(({sample:s,number})=><div className="voice-sample" key={s.id}>
        <span>登録区間 {number} · {s.startUs/1e6}秒〜{s.endUs/1e6}秒<small className="voice-sample-model">{s.modelName?`モデル ${voiceModelName(s)}（${s.modelHash.slice(0,8)}）`:voiceModelName(s)}</small>{s.audioStorageState!=="ready"&&<small>登録元の音声がないため再生できません。</small>}</span>
        <IconButton label={`登録区間${number}を再生`} icon="play" disabled={locked||busy||!s.audioAvailable} onClick={()=>void audio.start("",s.id,{voiceSampleId:s.id,expectedStartUs:s.startUs,expectedEndUs:s.endUs})}/>
        <IconButton label={`登録区間${number}の声を削除`} icon="trash" disabled={locked||busy} onClick={e=>void removeSample(detail!,s.id,number,e.currentTarget)}/>
        {audio.selected===s.id&&<div className="voice-sample-player">{audio.controls}</div>}
      </div>)}</div>}
      <ErrorNotice scope="voice" type="VoicePeopleSettings-operation" active={!!(error)}>{error}</ErrorNotice>
    </CommonModal>
    <CommonModal className="voice-dialog" open={!!editing} blocked={locked||busy} onDismiss={()=>setEditing(null)} restoreTarget={()=>opener.current} aria-label="登録した人物名を変更"><h2>人物名を変更</h2><label>人物名<input maxLength={200} value={name} onChange={e=>setName(e.target.value)} /></label><p>過去の会議に保存した名前は変わりません。</p><button disabled={locked||busy||!name.trim()} onClick={()=>void run(async()=>{await manage(editing!,name,null);setEditing(null);})}>保存</button><ErrorNotice scope="voice" type="VoicePeopleSettings-operation" active={!!(error)}>{error}</ErrorNotice></CommonModal>
    <CommonModal className="voice-dialog" open={!!deleting} blocked={locked||busy} onDismiss={()=>setDeleting(null)} restoreTarget={()=>opener.current} aria-label="人物と声を削除"><h2>「{deleting?.name}」の登録を削除</h2><p>登録した声をすべて削除します。今後の照合には使われません。</p><button disabled={locked||busy} onClick={()=>void run(async()=>{await manage(deleting!,null,null);setDeleting(null);})}>人物と声を削除</button><ErrorNotice scope="voice" type="VoicePeopleSettings-operation" active={!!(error)}>{error}</ErrorNotice></CommonModal>
  </section>;
}
