/* global versions */
import { playbackTimeline } from "../src/playback-follow";
import { transcriptionAdmissions } from "/src/transcription-admission.ts";
import {projectTranscript} from "../src/transcript-state";
import {groupTranscriptRows} from "../src/transcript-groups";
// Development-only browser fixture. Not imported by the application or build.
// Playwright routes index.html to this bootstrap for manual UI verification.
import { mockIPC, mockWindows } from "./startup-ready-mocks.ts";
import { toasts } from "../src/toast";
import { emit } from "@tauri-apps/api/event";
import { dataIdleRead } from "./data-idle-browser-fixture.js";
import { stampFixtureDraft } from "./transcript-draft-fixture.js";
import { createTagBackend } from "./meeting-tags-fixture.js";

const meetings = ["会議A", "会議B"].map((title, index) => ({ id: `meeting-${index}`, title, lifecycle: "recorded", sourceType:"recording", createdAt: 1791028800000, updatedAt: 1791028800000, lockVersion: 1 }));
const analysisColorKeys = value => Object.fromEntries(value.speakers.map(s => [s.id,
  value.speakerColorKeys?.[s.id] ?? (s.id.startsWith("manual:") ? s.id : `lineage:${s.id}`)]));
const consolidationReply = (value, draft, changed, speakerIdMap) => {
  const {speakerColorKeys, ...stored} = value;
  return {analysis:structuredClone(stored),draft:structuredClone(draft),changed,
    speakerIdMap:structuredClone(speakerIdMap),speakerColorKeys:analysisColorKeys(value)};
};
const analysis = { id: "analysis", meetingId: meetings[0].id, contentHash: "a".repeat(64), speakers: [{ id: "speaker-a", label: "話者A", displayName: "田中" }, { id: "speaker-b", label: "話者B", displayName: "佐藤" }], utterances: [
  { id: "speech-a", trackId: "microphone", startUs: 0, endUs: 15000000, recognizedText: "次の点検日は来週です。", effectiveText: "次の点検日は来週です。", attributionState: "assigned", speakerIds: ["speaker-a"] },
  { id: "speech-b", trackId: "system", startUs: 20000000, endUs: 25000000, recognizedText: "はい、確認します。", effectiveText: "はい、確認します。", attributionState: "overlap", speakerIds: ["speaker-a", "speaker-b"] },
] };
const candidate = { ...structuredClone(analysis), id: "candidate", contentHash: "b".repeat(64), utterances: analysis.utterances.map((item) => ({ ...item, id: `${item.id}-new`, effectiveText: `${item.effectiveText}（候補）` })) };
const engine = { executablePath: "", modelPath: "", vadModelPath: null, threads: 4, useGpu: false };
const diarEngine = { executablePath: "", segmentationModelPath: "", embeddingModelPath: "", runtimeLibraryPaths: [], threads: 4, clusterThresholdMilli: 1100, windowShiftMilli: 100, minDurationOnMs: 0, minDurationOffMs: 0 };
const fixture = window.monBrowserFixture = { calls: [], failSave: false, failPlayback: false, failPreferences: false, failAdopt: false, failRetry: false, persistenceDelayMs: 0, draft: null,
  showToast: input => toasts.show(input),
  notifications: () => toasts.getSnapshot().map(({key,id,message})=>({key,id,message})),
  notificationJobs: [], notificationWarnings: [], notificationFollowUp: "completed", notificationProofMode: "valid", notificationReadFail: false, notificationProofReads: [],
  deletedAudioMeetingIds: JSON.parse(sessionStorage.getItem("MON_DELETED_AUDIO_FIXTURE") ?? "[]"),
  unknownAudioMeetingIds: [],
  lostRetryResponse: false,
  diarizationPreferences: { id: "sherpa_profiles", lockVersion: 0, payload: { standard: structuredClone(diarEngine), highAccuracy: structuredClone(diarEngine) } },
  preferences: { id: "whisper_profiles", payload: { standard: structuredClone(engine), highAccuracy: structuredClone(engine) }, lockVersion: 0 },
  jobs: [{ id: "job-existing", kind: "transcription", state: "paused", completedUnits: 1, totalUnits: 3, errorCode: null, outputAnalysisId: null, pauseReason: "user", specHash: "a".repeat(64), retryOfJobId: null, attempt: 1 },
    { id: "job-failed", kind: "transcription", state: "failed", completedUnits: 2, totalUnits: 3, errorCode: "engine_failed", outputAnalysisId: null, pauseReason: null, specHash: "b".repeat(64), retryOfJobId: null, attempt: 1 }],
  currentId: analysis.id, previousId: null, candidateVisible: true, candidate, archivedDrafts: {},
};
fixture.tags = createTagBackend(id => meetings.some(meeting => meeting.id === id));
fixture.publishPlaybackTimeline=value=>playbackTimeline.publish(value);
fixture.releasePlaybackTimeline=owner=>playbackTimeline.release(owner);
fixture.beginTranscriptionAdmission=(meeting,title,operation)=>transcriptionAdmissions.begin(meeting,title,operation);
fixture.endTranscriptionAdmission=meeting=>transcriptionAdmissions.end(meeting);
const promptDefaults = {schemaVersion:1,extractPrompt:"既定の作成用プロンプト",citations:true};
fixture.promptPreferences = {id:"minutes_prompt_preferences",lockVersion:0,payload:structuredClone(promptDefaults),defaults:promptDefaults};
fixture.failPromptSave = false;
fixture.losePromptResponse = false;
const currentAnalysis = () => fixture.currentId === null ? null : fixture.currentId === analysis.id ? analysis : fixture.candidate;
fixture.setRecognitionReview=(ranges,empty=false)=>{const value=currentAnalysis();value.reviewRanges=structuredClone(ranges);if(empty)value.utterances=[];return fixture.emitTranscriptChange();};
const minutesSource = () => ({
  meetingLockVersion: meetings[0].lockVersion,
  currentId: fixture.currentId,
  contentHash: [analysis, fixture.candidate, ...(fixture.consolidationHistory ?? [])].find(item => item.id === fixture.currentId)?.contentHash ?? null,
  draft: fixture.draft ? { id: fixture.draft.id, lockVersion: fixture.draft.lockVersion } : null,
});
const switchDraft = (nextId) => {
  if (fixture.draft) fixture.archivedDrafts[fixture.draft.baseAnalysisId] = structuredClone(fixture.draft);
  fixture.draft = fixture.archivedDrafts[nextId] ? structuredClone(fixture.archivedDrafts[nextId]) : null;
};
window.isTauri = true;
fixture.emitNotification = (payload = {}) => emit("analysis-job-changed", payload);
fixture.emitJobProgress = payload => emit("analysis-job-progress", payload);
fixture.changeRecording = async patch => {
  fixture.recording = { ...fixture.recording, ...patch, revision: (fixture.recording?.revision ?? 0) + 1 };
  await emit("session-changed", structuredClone(fixture.recording));
};
fixture.emitWindowFocus = () => emit("tauri://focus", null);
fixture.emitRecordingSnapshot = (payload = fixture.recording) => emit("session-changed", payload);
fixture.emitTranscriptChange = (event = "analysis-version-changed", meetingId = meetings[0].id) => emit(event, meetingId);
fixture.emitDiarizationRuntime = payload => emit("diarization-runtime-progress", payload);
fixture.emitMinutesRuntime = payload => emit("minutes-runtime-progress", payload);
fixture.emitWorkerError = message => emit("analysis-worker-error", message);
fixture.emitUiPreferences = () => emit("ui-preferences-changed",fixture.uiPreferences?.lockVersion??0);
fixture.setUtterances = utterances => { analysis.utterances = structuredClone(utterances); };
fixture.setContentHash = hash => { analysis.contentHash = hash; };
fixture.seedLongMeetingList = () => {
  meetings.push(...Array.from({length:30},(_,index)=>({...structuredClone(meetings[0]),id:`list-fixture-${index}`,title:`一覧スクロール確認 ${index+1}`})));
};
// Rename the two stock meetings and append synthetic ones with distinct dates (list-heavy checks).
fixture.seedMeetings = titles => {
  const base = structuredClone(meetings[0]);
  titles.forEach((title, index) => {
    const row = meetings[index] ?? Object.assign(structuredClone(base), { id: `meeting-${index}`, lockVersion: 1 });
    row.title = title; row.createdAt = 1791028800000 - index * 86400000 * 2 - index * 1234567;
    if (!meetings[index]) meetings.push(row);
  });
};
// Selected metadata exposes the real VAD fields without files or model execution.
fixture.seedSelectedWhisper = () => {
  const entry = { packageId: "44444444-4444-4444-8444-444444444444", modelName: "スクロール検証用Whisper", modelVersion: "1", engine: "whisper.cpp", engineVersion: "test", totalBytes: 33, placementRecorded: true, ready: false, reviewHash: "a".repeat(64), compatibility: null };
  fixture.modelPlacements = [entry];
  fixture.modelProfiles = [
    { name: "standard", id: "33333333-3333-4333-8333-333333333333", profileVersion: 1, components: [{ roles: ["asr"], packageId: entry.packageId, modelName: entry.modelName, modelVersion: entry.modelVersion, engine: entry.engine, checkOperationId: "55555555-5555-4555-8555-555555555555", settingsMatch: true, compatibilityCurrent: true }], configurationComplete: false },
    { name: "high_accuracy", id: null, profileVersion: 0, components: [], configurationComplete: false },
  ];
  fixture.preferences.payload.standard.vadModelPath = "/synthetic/vad.bin";
};
fixture.setSpeakers = speakers => { analysis.speakers = structuredClone(speakers); };
// 話者分離をしていない会議と、話者分離のモデルを選んだ状態。
fixture.setSpeakersSeparated = value => { analysis.speakersSeparated = value; };
fixture.selectDiarizationModel = () => Object.assign(fixture.diarizationPreferences.payload.standard,
  { executablePath: "/synthetic/sherpa", segmentationModelPath: "/synthetic/segmentation.onnx", embeddingModelPath: "/synthetic/embedding.onnx" });
fixture.seedRegeneration = () => {
  fixture.jobs = []; fixture.regenerationMissingModels=false; fixture.regenerationReadFail=false;
  fixture.analysisFlow={id:crypto.randomUUID(),meetingId:meetings[0].id,stage:"review",lockVersion:1,transcriptionJob:null,diarizationJob:null,errorMessage:null,replacementRequested:false,readyToPublish:false};
};
fixture.regenerationTarget = async () => {
  const draft = await stampFixtureDraft(fixture.draft);
  return {target:fixture.currentId?{analysisId:fixture.currentId,contentHash:currentAnalysis().contentHash,draft:draft?{id:draft.id,contentHash:draft.contentHash,lockVersion:draft.lockVersion}:null}:null,flow:fixture.analysisFlow?{id:fixture.analysisFlow.id,lockVersion:fixture.analysisFlow.lockVersion}:null};
};
fixture.finishRegeneration = async () => {
  fixture.analysisFlow={...fixture.analysisFlow,stage:"diarization",lockVersion:3,readyToPublish:true,replacementReady:true,
    transcriptionJob:{id:"regen-asr",kind:"transcription",state:"succeeded"},diarizationJob:{id:"regen-diar",kind:"diarization",state:"succeeded",outputAnalysisId:"regenerated-analysis"}};
  await emit("analysis-job-changed",{});
};
fixture.setMeetingTitle = (id,title) => { const meeting = meetings.find(m => m.id === id); if(!meeting) throw Error("Unknown fixture meeting"); meeting.title = title; };
fixture.setMeetingSource = (id,sourceType) => { const meeting = meetings.find(m => m.id === id); if(!meeting) throw Error("Unknown fixture meeting"); meeting.sourceType=sourceType;meeting.lifecycle=sourceType === "audio_import" ? "imported" : "recorded"; };
fixture.meetingAudio = { endUs:3600000000, sessions:{},holdModes:[],pending:[],failModes:[],corrupt:null,gaps:[] };
// Opt-in native preparation protocol for cancellation checks. Older suites
// intentionally keep their late-reply bridge to exercise client fallback.
fixture.preparation = { strict:false, reservations:{}, holdRegister:false, registerPending:[], responsive:false, losePrepare:false, loseReceipt:false, failCancel:false, failClose:false };
const preparationEntry = args => {
  if(!fixture.preparation.strict)return null;
  const entry=fixture.preparation.reservations[args.preparationId];
  if(!entry||entry.claimed||entry.cancelled)throw Error("未登録・使用中・取消済みの音声準備です");
  entry.claimed=true;return entry;
};
const publishPlayback = (entry,info) => {
  if(entry?.cancelled){delete fixture.preparation.reservations[entry.id];throw Error("音声の再生準備を取り消しました");}
  fixture.meetingAudio.sessions[info.token]=info;
  if(entry)entry.token=info.token;
  if(entry&&fixture.preparation.losePrepare)throw Error("模擬音声準備の応答喪失");
  return info;
};
fixture.makeNotificationJob = (patch = {}) => ({ id: crypto.randomUUID(), kind: "transcription", meetingId: meetings[0].id, meetingTitle: meetings[0].title, operationId: crypto.randomUUID(), inputHash: "b".repeat(64), specHash: "a".repeat(64), state: "queued", createdAt: Date.now(), updatedAt: Date.now(), attempt: 1, retryOfJobId: null, completedUnits: 0, totalUnits: 2, errorCode: null, pauseReason: null, outputAnalysisId: null, ...patch });
mockWindows("main");
mockIPC(async (command, args) => {
  if(fixture.preparation.strict&&["register_playback_preparation","cancel_playback_preparation","finish_playback_preparation"].includes(command)){
    fixture.calls.push({command,args:structuredClone(args)});
    const data=fixture.preparation,id=args.preparationId;
    if(command==="register_playback_preparation"){
      if(data.reservations[id])throw Error("音声準備IDが重複しています");
      data.reservations[id]={id,claimed:false,cancelled:false,token:null,reject:null};
      if(data.holdRegister)await new Promise(resolve=>data.registerPending.push({id,release:resolve}));
    }else if(command==="cancel_playback_preparation"){
      if(data.failCancel)throw Error("模擬取消要求の失敗");
      const entry=data.reservations[id];
      if(entry){entry.cancelled=true;if(entry.token){delete fixture.meetingAudio.sessions[entry.token];delete data.reservations[id];}
        else if(!entry.claimed)delete data.reservations[id];
        else if(data.responsive&&entry.reject){entry.reject(Error("音声の照合を中断しました"));delete data.reservations[id];}}
    }else{
      const entry=data.reservations[id];
      if(!entry||entry.cancelled||entry.token!==args.playbackToken)throw Error("音声準備と受取トークンが一致しません");
      delete data.reservations[id];
      if(data.loseReceipt)throw Error("模擬受取確認の応答喪失");
    }
    return null;
  }
  if (command === "get_analysis_preparations") return fixture.analysisPreparations??[];
  if (command === "get_analysis_notification_jobs") {
    fixture.calls.push({ command, args: structuredClone(args) });
    if (fixture.notificationReadFail) throw Error("模擬解析通知読込失敗");
    const latest = new Set(), active = new Set(["queued", "running", "pausing", "paused", "interrupted"]);
    return structuredClone([...fixture.notificationJobs].sort((a, b) => b.createdAt - a.createdAt).filter(job => {
      const group = JSON.stringify([job.meetingId, job.kind]), first = !latest.has(group); latest.add(group);
      return first || active.has(job.state) || args.watchedJobIds.includes(job.id);
    }));
  }
  if (command === "get_analysis_notification_output") {
    fixture.calls.push({ command, args: structuredClone(args) }); fixture.notificationProofReads.push(args.jobId);
    if (fixture.notificationProofMode === "lost") throw Error("模擬出力照合の応答喪失");
    if (fixture.notificationProofMode === "delay") await new Promise(resolve => { fixture.releaseNotificationProof = resolve; });
    const job = fixture.notificationJobs.find(job => job.id === args.jobId);
    if (!job || job.state !== "succeeded") throw Error("模擬通知対象の成功ジョブがありません");
    return { job: { ...structuredClone(job), ...(fixture.notificationProofMode === "foreign" ? { meetingId: meetings[1].id } : {}) }, contentHash: "c".repeat(64), publicationState: fixture.notificationProofMode === "hidden" ? "internal_snapshot" : fixture.notificationPublication ?? "candidate", warnings: structuredClone(fixture.notificationWarnings), ...(job.kind === "diarization" ? { followUp: fixture.notificationFollowUp } : {}) };
  }
  if (command === "get_ui_preferences" && fixture.uiReadFail) throw Error("模擬表示設定読込失敗");
  if (command === "get_ui_preferences" && fixture.uiPreferences) return structuredClone(fixture.uiPreferences);
  if (command === "get_storage_write_state" && fixture.writeState) return structuredClone(fixture.writeState);
  const baseline = dataIdleRead(command);
  if (command === "get_ready_analysis_flows" && fixture.analysisFlow?.readyToPublish) return [structuredClone(fixture.analysisFlow)];
  if (baseline !== undefined) return baseline;
  fixture.calls.push({ command, args });
  switch (command) {
    case "get_meeting_deletion_availability": return args.meetingIds.map(meetingId => ({
      meetingId, available:true, audioDeleted:fixture.unknownAudioMeetingIds.includes(meetingId) ? null : fixture.deletedAudioMeetingIds.includes(meetingId), blockers:[],
    }));
    case "record_meeting_open_failure": return null;
    case "get_storage_bootstrap": return {meetingRoot:"/synthetic/meetings",activeMeetingRoot:"/synthetic/meetings",restartRequired:false,modelsRoot:"/synthetic/models",bootstrapPath:"/synthetic/config/bootstrap.json",revision:0,origin:"default"};
    case "get_minutes_markdown": return null;
    case "get_model_download_guidance": return {pending:false};
    case "dismiss_model_download_guidance": return {pending:false};
    case "list_job_history": return {items:[],nextCursor:null,storageError:null};
    case "get_official_model_options": return [];
    case "get_recording_snapshot":
      if (window.monHoldRecordingSnapshot) await new Promise(resolve => { fixture.releaseRecordingSnapshot = resolve; });
      return structuredClone(fixture.recording ?? { revision: 0, phase: "idle", elapsedMs: 0, microphoneConnected: false, systemAudioConnected: false, meetingId: null, sessionId: null, errorMessage: null });
    case "capture_available": return false;
    case "save_ui_preferences": {
      if(fixture.uiMode === "delay") await new Promise(resolve=>{fixture.releaseUiSave=resolve;});
      if(fixture.uiMode === "fail") throw Error("模擬表示設定保存失敗");
      const current = fixture.uiPreferences ?? dataIdleRead("get_ui_preferences");
      if (args.expectedLockVersion !== current.lockVersion) throw Error("模擬表示設定の競合");
      fixture.uiPreferences = { ...current, payload: structuredClone(args.payload), lockVersion: current.lockVersion + (JSON.stringify(current.payload) === JSON.stringify(args.payload) ? 0 : 1) };
      await emit("ui-preferences-changed", fixture.uiPreferences.lockVersion);
      if(fixture.uiMode === "lostUnreadable") fixture.uiReadFail=true;
      if(["lost","lostUnreadable"].includes(fixture.uiMode)) throw Error("模擬表示設定の応答喪失");
      return structuredClone(fixture.uiPreferences);
    }
    case "get_audio_import": return { revision: 0, phase: "idle", busy: false, recordingBlocked: false, token: null, fileName: null, info: null, sourceBytes: null, requiredBytes: null, availableBytes: null, completed: 0, progress: null, saved: null, errorMessage: null };
    case "get_model_placements": return structuredClone(fixture.modelPlacements ?? []);
    case "get_model_profiles": return structuredClone(fixture.modelProfiles ?? ["standard", "high_accuracy"].map(name => ({ name, id: null, profileVersion: 0, components: [], configurationComplete: false })));
    case "get_meeting_audio_summary": {
      if(fixture.deletedAudioMeetingIds.includes(args.meetingId)) throw Error("音声は削除済みのため再生・再解析できません。文字起こし・議事録・根拠は保持されています");
      if(fixture.meetingSummaryFailure) throw Error("模擬の保存音声確認失敗");
      const summary = {schemaVersion:1,durationUs:fixture.meetingDurations?.[args.meetingId]??fixture.meetingAudio.endUs,modes:fixture.meetingPlaybackModes??["mixed"],...fixture.meetingSummaryExtra};
      if(fixture.holdMeetingSummaries) return new Promise(resolve => {
        (fixture.pendingMeetingSummaries??=[]).push({meetingId:args.meetingId,release:()=>resolve(summary)});
      });
      return summary;
    }
    case "get_analysis_flow":
      if(fixture.regenerationReadFail)throw Error("模擬解析状態読込失敗");
      return args.meetingId===meetings[0].id?structuredClone(fixture.analysisFlow??null):null;
    case "get_transcription_regeneration_target": return fixture.regenerationTarget();
    case "regenerate_transcription": {
      const request=args.request;
      if(fixture.analysisFlow?.id===request.operationId)return structuredClone(fixture.analysisFlow);
      if(fixture.regenerationMissingModels)throw Error("設定のローカルAIでモデルを導入してください");
      if(JSON.stringify(request.expected)!==JSON.stringify(await fixture.regenerationTarget()))throw Error("確認後に文字起こしが変わりました");
      fixture.regenerationRequest=structuredClone(request);fixture.regenerationGlobalThreads=fixture.preferences.payload.standard.threads;
      fixture.analysisFlow={id:request.operationId,meetingId:request.meetingId,stage:"transcription",lockVersion:0,transcriptionJob:null,diarizationJob:null,errorMessage:null,replacementRequested:request.expected.target!==null,readyToPublish:false};
      if(fixture.regenerationLostResponse){fixture.regenerationLostResponse=false;fixture.regenerationReadFail=!!fixture.regenerationUnreadable;throw Error("模擬再生成受付応答喪失");}
      return structuredClone(fixture.analysisFlow);
    }
    case "separate_speakers": {
      const request=args.request;
      if(JSON.stringify(request.expected)!==JSON.stringify(await fixture.regenerationTarget()))throw Error("確認後に文字起こしが変わりました");
      if(fixture.separationFail)throw Error("模擬話者分離の受付失敗");
      fixture.separationRequest=structuredClone(request);
      const job={...fixture.makeNotificationJob({id:"separation-job",kind:"diarization",state:"running",operationId:`flow:${request.operationId}:diarization`})};
      fixture.jobs=[job];
      fixture.analysisFlow={id:request.operationId,meetingId:request.meetingId,stage:"diarization",lockVersion:1,transcriptionJob:null,diarizationJob:job,errorMessage:null,replacementRequested:false,readyToPublish:false,speakerSeparation:true};
      if(fixture.separationLostResponse){fixture.separationLostResponse=false;throw Error("模擬話者分離受付応答喪失");}
      return structuredClone(fixture.analysisFlow);
    }
    case "publish_regenerated_transcription": {
      if(fixture.analysisFlow?.id!==args.flowId||fixture.analysisFlow.lockVersion!==args.expectedLockVersion||!fixture.analysisFlow.replacementReady)throw Error("模擬再生成完了対象不一致");
      const target=(await fixture.regenerationTarget()).target;
      if(args.confirmedTarget && JSON.stringify(target)!==JSON.stringify(args.confirmedTarget)) throw Error("確認後に文字起こしが編集されました。置き換えの確認を開き直してください。");
      if(!args.confirmedTarget && JSON.stringify(target)!==JSON.stringify(fixture.regenerationRequest.expected.target)){
        return {status:"confirmationRequired",flow:structuredClone(fixture.analysisFlow),target,meetingTitle:meetings[0].title};
      }
      fixture.candidate={...structuredClone(analysis),id:"regenerated-analysis",contentHash:"d".repeat(64),utterances:analysis.utterances.map(u=>({...u,effectiveText:"再生成された本文"}))};
      fixture.currentId=fixture.candidate.id;fixture.draft=null;fixture.candidateVisible=false;
      fixture.analysisFlow={...fixture.analysisFlow,stage:"review",lockVersion:4,readyToPublish:false,replacementReady:false,errorMessage:null};
      await emit("analysis-flow-changed",{});return {status:"published",flow:structuredClone(fixture.analysisFlow)};
    }
    case "get_meeting_analysis_audio": if (fixture.failTracks) throw Error("模擬トラック読込失敗"); return fixture.trackPlan??{ tracks: [{ id: "microphone", kind: "mic", startUs: 0, endUs: 15000000 }, { id: "system", kind: "system", startUs: 20000000, endUs: 25000000 }] };
    case "get_diarization_preferences": return structuredClone(fixture.diarizationPreferences);
    case "rename_meeting": {
      const meeting=meetings.find(item=>item.id===args.id);
      if(fixture.failRename)throw Error("合成の会議名保存失敗");
      if(!meeting||meeting.lockVersion!==args.expectedLockVersion)throw Error("合成の会議更新競合");
      meeting.title=args.title.trim();meeting.lockVersion++;return structuredClone(meeting);
    }
    case "list_meetings": return structuredClone(meetings);
    case "list_meeting_tags": return fixture.tags.snapshot();
    case "add_meeting_tag": case "remove_meeting_tag": return fixture.tags.change(command, args.meetingId, args.name);
    case "get_meeting":
      if (fixture.failMeetingRead) throw Error("模擬会議読込失敗");
      return fixture.missingMeetingId === args.id ? null : meetings.find((meeting) => meeting.id === args.id) ?? null;
    case "get_current_analysis": {
      const result = args.meetingId === meetings[0].id ? structuredClone(currentAnalysis()) : null;
      if(result)result.speakerColorKeys=analysisColorKeys(result);
      if (fixture.holdAnalysisRead) await new Promise(resolve => { fixture.releaseAnalysisRead = resolve; });
      return result;
    }
    case "get_speakers_separated": return currentAnalysis().speakersSeparated !== false;
    case "record_transcript_review": return null;
    case "get_transcript_draft":
      if (fixture.failDraftRead) throw Error("模擬下書き読込失敗");
      return args.meetingId === meetings[0].id ? stampFixtureDraft(fixture.draft) : null;
    case "begin_transcript_draft":
      fixture.draft = { id: crypto.randomUUID(), meetingId: meetings[0].id, baseAnalysisId: fixture.currentId, payload: { schema_version:4, speaker_names: [], utterances: [] }, lockVersion: 0, updatedAt: 1791028800000 };
      return stampFixtureDraft(fixture.draft);
    case "save_transcript_draft":
      if (fixture.holdTranscriptSave) {
        await new Promise(resolve => { fixture.releaseTranscriptSave = resolve; });
      } else {
        await new Promise(resolve => setTimeout(resolve, fixture.persistenceDelayMs));
      }
      if (fixture.failSave) throw new Error("模擬保存競合");
      if (args.expectedLockVersion !== fixture.draft.lockVersion) throw new Error("版番号不一致");
      fixture.draft = { ...fixture.draft, payload: structuredClone(args.payload), lockVersion: fixture.draft.lockVersion + 1 };
      await stampFixtureDraft(fixture.draft);
      if (fixture.lostTranscriptSaveResponse) { fixture.lostTranscriptSaveResponse = false; throw Error("模擬本文保存応答喪失"); }
      return stampFixtureDraft(fixture.draft);
    case "get_asr_preferences": return structuredClone(fixture.preferences);
    case "get_analysis_jobs": return args.meetingId === meetings[0].id ? structuredClone(fixture.jobs) : [];
    case "get_minutes_source": return args.meetingId === meetings[0].id ? structuredClone(minutesSource()) : { meetingLockVersion: 1, currentId: null, contentHash: null, draft: null };
    case "get_analysis_preview": return structuredClone(args.analysisId === analysis.id ? analysis : fixture.candidate);
    case "get_analysis_version_draft": return structuredClone(fixture.draft?.baseAnalysisId === args.analysisId ? fixture.draft : fixture.archivedDrafts[args.analysisId] ?? null);
    case "start_transcription": {
      if (fixture.failStart) throw Error("模擬文字起こし開始失敗");
      fixture.jobs.unshift({ id: "job-started", kind: "transcription", state: "queued", completedUnits: 0, totalUnits: 3, errorCode: null, outputAnalysisId: null, pauseReason: null, specHash: "c".repeat(64), retryOfJobId: null, attempt: 1 });
      return structuredClone(fixture.jobs[0]);
    }
    case "start_diarization": {
      if (fixture.failStart) throw Error("模擬話者分離開始失敗");
      const job = { ...fixture.jobs[0], id: crypto.randomUUID(), kind: "diarization", state: "queued", operationId: args.request.input.operationId, completedUnits: 0, retryOfJobId: null, attempt: 1 };
      fixture.jobs.unshift(job); return structuredClone(job);
    }
    case "retry_transcription":
    case "retry_diarization": {
      if (fixture.failRetry) throw new Error("模擬再試行エラー");
      const request = args.request;
      const source = fixture.jobs.find((job) => job.id === request.jobId);
      if (!source || request.meetingId !== meetings[0].id || request.expectedSpecHash !== source.specHash || source.kind !== (command === "retry_diarization" ? "diarization" : "transcription") || !["failed", "cancelled"].includes(source.state)) throw new Error("再試行条件不一致");
      const existing = fixture.jobs.find((job) => job.operationId === request.operationId);
      if (existing) return structuredClone(existing);
      const next = { ...source, id: `retry-${request.operationId}`, state: "queued", retryOfJobId: source.id, attempt: source.attempt + 1, operationId: request.operationId, errorCode: null };
      fixture.jobs.unshift(next);
      if (fixture.lostRetryResponse) { fixture.lostRetryResponse = false; throw Error("模擬再試行応答喪失"); }
      return structuredClone(next);
    }
    case "pause_analysis_job":
    case "resume_analysis_job":
    case "cancel_analysis_job": {
      const job = fixture.jobs.find((item) => item.id === args.jobId);
      job.state = command === "pause_analysis_job" ? "paused" : command === "resume_analysis_job" ? "running" : "cancelled";
      return structuredClone(job);
    }
    case "adopt_analysis_candidate": {
      if (fixture.failAdopt) throw new Error("模擬採用競合");
      const request = args.request;
      const state = versions();
      if (request.expectedContentHash !== fixture.candidate.contentHash || request.expectedMeetingLockVersion !== state.meetingLockVersion || JSON.stringify(request.expectedDraft) !== JSON.stringify(state.draft)) throw new Error("採用時の競合");
      fixture.previousId = fixture.currentId;
      fixture.currentId = fixture.candidate.id;
      fixture.candidateVisible = false;
      switchDraft(fixture.currentId);
      meetings[0].lockVersion++;
      if (fixture.lostPublicationResponse) { fixture.lostPublicationResponse = false; throw Error("模擬採用応答喪失"); }
      return fixture.foreignPublicationReceipt ? { id: "foreign", contentHash: "wrong", previousId: null, meetingLockVersion: 0 } : { id: fixture.currentId, contentHash: fixture.candidate.contentHash, previousId: fixture.previousId, meetingLockVersion: meetings[0].lockVersion };
    }
    case "restore_analysis_version": {
      const target = args.expectedPreviousId === analysis.id ? analysis : fixture.candidate;
      const state = versions();
      if (args.expectedPreviousId !== fixture.previousId || args.expectedContentHash !== target.contentHash || args.expectedMeetingLockVersion !== state.meetingLockVersion || JSON.stringify(args.expectedDraft) !== JSON.stringify(state.draft)) throw new Error("復元時の競合");
      const prior = fixture.currentId;
      fixture.currentId = fixture.previousId; fixture.previousId = prior;
      switchDraft(fixture.currentId); meetings[0].lockVersion++;
      if (fixture.lostPublicationResponse) { fixture.lostPublicationResponse = false; throw Error("模擬復元応答喪失"); }
      return fixture.foreignPublicationReceipt ? { id: "foreign", contentHash: "wrong", previousId: null, meetingLockVersion: 0 } : { id: fixture.currentId, contentHash: target.contentHash, previousId: fixture.previousId, meetingLockVersion: meetings[0].lockVersion };
    }
    case "get_speaker_completion_preferences": return structuredClone(fixture.speakerCompletionPreferences??={id:"speaker_completion",lockVersion:0,payload:{similarityThresholdMilli:700,marginThresholdMilli:100}});
    case "save_speaker_completion_preferences": {
      const current=fixture.speakerCompletionPreferences;
      if(!current||current.lockVersion!==args.expectedLockVersion)throw Error("話者補完設定の競合");
      const p=args.payload;
      if([p.similarityThresholdMilli,p.marginThresholdMilli].some(v=>!Number.isInteger(v)||v<0||v>1000||v%10!==0))throw Error("補完設定が不正です");
      current.payload=structuredClone(p);current.lockVersion++;
      if(fixture.loseCompletionPreferencesReply){fixture.loseCompletionPreferencesReply=false;throw Error("合成の話者補完設定応答喪失");}
      return structuredClone(current);
    }
    case "get_voice_matching_preferences": return structuredClone(fixture.voiceMatchingPreferences??={id:"voice_matching",lockVersion:0,payload:{similarityThresholdMilli:700,marginThresholdMilli:100}});
    case "save_voice_matching_preferences": {
      const current=fixture.voiceMatchingPreferences;
      if(!current||current.lockVersion!==args.expectedLockVersion)throw Error("声の設定の競合");
      if(Object.values(args.payload).some(v=>!Number.isInteger(v)||v<0||v>1000||v%10!==0))throw Error("閾値が不正です");
      current.payload=structuredClone(args.payload);current.lockVersion++;
      if(fixture.loseVoicePreferencesReply){fixture.loseVoicePreferencesReply=false;throw Error("合成の声の設定応答喪失");}
      return structuredClone(current);
    }
    case "consolidate_transcript": {
      const request=args.request,base=currentAnalysis(),draft=fixture.draft;
      const receipt=fixture.consolidationReceipts?.[request.operationId];
      if(receipt){
        if(JSON.stringify(receipt.request)!==JSON.stringify(request)||fixture.currentId!==receipt.analysis.id||draft)throw Error("統合の確認対象が変更されています");
        return consolidationReply(receipt.analysis,null,true,receipt.speakerIdMap);
      }
      if(fixture.failConsolidation)throw Error("合成の発言統合失敗");
      if(request.meetingId!==base.meetingId||request.analysisId!==base.id||request.expectedContentHash!==base.contentHash||JSON.stringify(request.expectedDraft)!==JSON.stringify(draft?{id:draft.id,lockVersion:draft.lockVersion}:null))throw Error("統合前の内容が変更されています");
      const view=projectTranscript(structuredClone(base),draft?.payload??null),groups=groupTranscriptRows(view.utterances,view.utterances);
      if(!groups.some(g=>g.length>1))return consolidationReply(base,draft,false,Object.fromEntries(base.speakers.map(s=>[s.id,s.id])));
      const hidden=new Set(draft?.payload.speaker_merges?.map(m=>m.source_id)??[]);
      const active=view.speakers.filter(s=>!hidden.has(s.id));
      const before=structuredClone(base),speakerIds=new Map(active.map(s=>[s.id,crypto.randomUUID()]));
      const sourceColorKeys=analysisColorKeys(view);
      const fragmentSeparator = (previous, next) => /[\p{Script=Latin}\p{N}]$/u.test(previous) && /^[\p{Script=Latin}\p{N}]/u.test(next) ? " " : "";
      const text=(group,key)=>group.reduce((text,row)=>text+fragmentSeparator(text,row[key])+row[key],"");
      const next={...view,id:crypto.randomUUID(),contentHash:'f'.repeat(64),speakerColorKeys:Object.fromEntries(active.map(s=>[speakerIds.get(s.id),sourceColorKeys[s.id]])),speakers:active.map(s=>({...s,id:speakerIds.get(s.id)})),utterances:groups.map(g=>({...g[0],id:crypto.randomUUID(),sourceUtteranceId:undefined,endUs:g.at(-1).endUs,recognizedText:text(g,'recognizedText'),effectiveText:text(g,'effectiveText'),speakerIds:g[0].speakerIds.map(id=>speakerIds.get(id))}))};
      (fixture.consolidationHistory??=[]).push(before);
      if(draft)fixture.archivedDrafts[before.id]=structuredClone(draft);
      Object.assign(analysis,next);fixture.currentId=next.id;fixture.previousId=before.id;fixture.draft=null;meetings[0].lockVersion++;
      const speakerIdMap=Object.fromEntries(speakerIds);
      (fixture.consolidationReceipts??={})[request.operationId]={request:structuredClone(request),analysis:structuredClone(next),speakerIdMap};
      if(fixture.loseConsolidationReply){fixture.loseConsolidationReply=false;throw Error("合成の発言統合応答喪失");}
      return consolidationReply(next,null,true,speakerIdMap);
    }
    case "prepare_meeting_playback": {
      const entry=preparationEntry(args);
      const data=fixture.meetingAudio,mode=args.request.mode;
      if(args.request.startReference && fixture.holdPlayback) await new Promise((resolve,reject)=>{fixture.releasePlayback=resolve;if(entry)entry.reject=reject;});
      if(args.request.startReference && fixture.failPlayback) throw Error("音声ファイルのハッシュが保存時と一致しません");
      const info={token:crypto.randomUUID(),sampleRate:16000,channels:1,totalFrames:Math.ceil(data.endUs*16000/1000000),startUs:0,endUs:data.endUs,trackKind:mode,alignment:"unverified"};
      const gaps=data.gaps.filter(gap=>mode==="both"? ["mic","system"].includes(gap.trackKind):gap.trackKind===mode)
        .map(gap=>({...structuredClone(gap),startFrame:Math.floor(gap.startUs*16000/1e6),endFrame:Math.ceil(gap.endUs*16000/1e6)}))
        .sort((a,b)=>a.startFrame-b.startFrame||a.endFrame-b.endFrame||a.trackKind.localeCompare(b.trackKind));
      if(gaps.length)info.missingRanges=gaps;
      if(data.holdModes.includes(mode)) await new Promise((resolve,reject)=>{if(entry)entry.reject=reject;data.pending.push({mode,preparationId:args.preparationId,token:info.token,release:resolve});});
      if(data.failModes.includes(mode)) throw Error("指定した会議音声に欠損があります");
      Object.assign(info,data.corrupt??{});return publishPlayback(entry,info);
    }
    case "prepare_utterance_playback": {
      const entry=preparationEntry(args);
      if (fixture.holdPlayback) await new Promise((resolve,reject) => { fixture.releasePlayback = resolve;if(entry)entry.reject=reject; });
      if (fixture.failPlayback) throw new Error("音声ファイルのハッシュが保存時と一致しません");
      return publishPlayback(entry,{ token: "audio-token", sampleRate: 48000, channels: 2, totalFrames: 720000, startUs: 0, endUs: 15000000, trackKind: "mic", alignment: "unverified" });
    }
    case "read_playback_chunk": {
      const info=fixture.meetingAudio.sessions[args.token];
      let frames = Math.min(65536, (info?.totalFrames??720000) - args.offsetFrames);
      for(const gap of info?.missingRanges??[]) {
        if(gap.startFrame<=args.offsetFrames&&args.offsetFrames<gap.endFrame)throw Error("現在位置の音声は欠損しています");
        if(gap.startFrame>args.offsetFrames)frames=Math.min(frames,gap.startFrame-args.offsetFrames);
      }
      const channels=info?.channels??2;
      const bytes = new ArrayBuffer(12 + frames * channels * 4);
      const view = new DataView(bytes);
      view.setUint32(0, info?.sampleRate??48000, true);
      view.setUint32(4, channels, true);
      view.setUint32(8, frames, true);
      return bytes; // Silent PCM: browser verification must not produce noise.
    }
    case "close_playback": if(fixture.preparation.failClose)throw Error("模擬音声解放の失敗");delete fixture.meetingAudio.sessions[args.token]; return null;
    case "finish_main_close": return null;
    case "get_minutes_prompt_preferences": return structuredClone(fixture.promptPreferences);
    case "save_minutes_prompt_preferences": {
      if (fixture.failPromptSave) throw Error("模擬プロンプト保存失敗");
      if (fixture.promptPreferences.lockVersion !== args.expectedLockVersion) throw Error("プロンプト設定の競合");
      fixture.promptPreferences.payload = structuredClone(args.payload);
      fixture.promptPreferences.lockVersion++;
      if (fixture.losePromptResponse) { fixture.losePromptResponse=false; throw Error("模擬プロンプト応答欠落"); }
      return structuredClone(fixture.promptPreferences);
    }
    case "get_minutes_preferences": return { id: "llama_profiles", lockVersion: 0, payload: { standard: { executablePath: "", modelPath: "", threads: 4, contextTokens: 8192, predictionTokens: 2048, gpuLayers: 0, seed: 1, promptBudget: 5400, ...fixture.minutesEngine }, highAccuracy: { executablePath: "", modelPath: "", threads: 4, contextTokens: 8192, predictionTokens: 2048, gpuLayers: 0, seed: 1, promptBudget: 5400 } } };
    case "get_current_minutes": return null;
    case "get_minutes_draft": return null;
    case "get_minutes_exports": return [];
    case "get_voice_context": return { supported: true, analysisId: fixture.currentId ?? "analysis", workingHash: "d".repeat(64), bookHash: "e".repeat(64), people: [], matches: [], windows: [], registrationCandidates: [] };
    default: throw new Error(`Unexpected fixture command: ${command}`);
  }
}, { shouldMockEvents: true });
await import("../src/bootstrap.tsx");
