// Development-only IPC simulation for #341. No real meetings, audio or settings.
import { mockIPC } from "./startup-ready-mocks.ts";
import { emit } from "@tauri-apps/api/event";
window.skipDataFixtureMain = true;
const { dataSaveIPC } = await import("./data-save-browser-fixture.js");
const f = window.dataFixture;
f.snapshot = { ...f.snapshot, deletionPreview: null, deletionReceipt: null, audioDeletionPreview: null, audioDeletionReceipt: null };
const idle = structuredClone(f.snapshot);
const at = 1791160000000, day = 24 * 3600_000;
const make = (title, lifecycle, n) => ({ id: crypto.randomUUID(), title, lifecycle, sourceType: lifecycle === "imported" ? "audio_import" : lifecycle === "draft" ? null : "recording", createdAt: at - n * day, updatedAt: at - n * day, lockVersion: 1 });
f.meetings = [
  make("週次定例（プロダクト）", "recorded", 0), make("顧客ヒアリング（A社）", "imported", 1), make("新機能の設計レビュー", "recorded", 2),
  make("四半期計画の打ち合わせ", "recorded", 3), make("採用面接の振り返り", "recorded", 4), make("障害対応の事後検討", "recorded", 5),
  make("営業企画の進め方", "draft", 6), make("経営会議 2026年10月", "recorded", 7),
];
const idOf = title => f.meetings.find(m => m.title === title).id;
f.meetingBlockers = {
  [idOf("四半期計画の打ち合わせ")]: [{ kind: "job", reason: "録音の保存中のため、完了するまで削除できません。", jobId: crypto.randomUUID() }],
  [idOf("障害対応の事後検討")]: [{ kind: "job", reason: "文字起こしを実行中のため、完了するまで削除できません。", jobId: crypto.randomUUID() }],
};
const b = window.bulkFixture = {
  // 会議ごとの模擬: unregistered | refuse | fail | unknown | attention | slow | restart（完了したが、続けるには再起動が要る）
  behavior: {}, audioDeletedIds: new Set([idOf("採用面接の振り返り")]), log: [], release: null,
  deleted: [], audioDeleted: [], idOf,
  // 削除できるかの問い合わせ1回ごとの会議名。
  checked: [],
  // 一覧の会議から行を組み立てるときに読む値（状態）の、読み取りの回数。
  rowReads: 0,
  // コマンドごとの呼び出しの回数。
  counts: {},
  diagnostics: [],
  reread: () => emit("background-cleanup-finished"),
  addMeetings: count => { f.meetings = [...f.meetings, ...Array.from({ length: count }, (_, i) => make(`多数の会議${i}`, "recorded", 9 + i))]; return emit("background-cleanup-finished"); },
  // 裏の処理で会議が増えて、一覧が読み直される。
  addMeeting: title => { f.meetings = [...f.meetings, make(title, "recorded", 8)]; return emit("background-cleanup-finished"); },
};
const scenario = new URLSearchParams(location.search).get("scenario") ?? "";
if (scenario === "availability-fail") b.availabilityFail = true;
const preview = (kind, meetingId) => kind === "deletion"
  ? { scopeMode: "directory", targetDirectory: `/synthetic/meetings/${meetingId}`, confirmationId: crypto.randomUUID(), operationId: crypto.randomUUID(), meetingId,
    title: f.meetings.find(m => m.id === meetingId)?.title ?? "会議", phase: "review", pending: false, executeAllowed: true, resumeReason: null, keepAllowed: false,
    pathCount: 3, processedPaths: 0, fileCount: 1, missingCount: 0, changedCount: 0, unregisteredCount: b.behavior[meetingId] === "unregistered" ? 1 : 0, bytes: 1048576, rowCount: 20, rowPhaseCommitted: false }
  : { confirmationId: crypto.randomUUID(), operationId: crypto.randomUUID(), meetingId, sourceOperationId: null, reconfirmationSourceKind: null, phase: "review", pending: false, executeAllowed: true, resumeReason: null,
    keepAllowed: false, reconfirmationAllowed: false, includeUnregisteredRecorded: null, pathCount: 2, processedFiles: 0, audioFiles: 1, audioBytes: 20, missingAudioFiles: 0, changedAudioFiles: 0,
    unregisteredAudioFiles: b.behavior[meetingId] === "unregistered" ? 1 : 0, unclassifiedFiles: 1,
    retained: { analysisRevisions: 2, utterances: 105, minutesRevisions: 2, drafts: 2, jobs: 3, externalExportRecords: 1 }, tracks: [], priorDeletionCompleted: false };
const start = (kind, patch) => f.changed({ ...idle, token: crypto.randomUUID(), kind, ...patch });
mockIPC(async (command, args) => {
  b.counts[command] = (b.counts[command] ?? 0) + 1;
  if (command === "get_meeting_deletion_availability") {
    b.checked.push(args.meetingIds.map(id => f.meetings.find(row => row.id === id).title));
    if (b.availabilityFail) throw Error("会議の状態を読み込めませんでした");
    return args.meetingIds.map(meetingId => {
      const blockers = f.meetingBlockers[meetingId] ?? [];
      const m = f.meetings.find(row => row.id === meetingId);
      return { meetingId, available: blockers.length === 0, audioDeleted: b.audioDeletedIds.has(meetingId) ? true : m?.lifecycle === "draft" ? null : false, blockers: structuredClone(blockers) };
    });
  }
  if (command === "list_meetings") return structuredClone(f.meetings).map(({ lifecycle, ...row }) => Object.defineProperty(row, "lifecycle", { enumerable: true, get() { b.rowReads++; return lifecycle; } }));
  if (command === "get_meeting_list_diagnostics") return { items: structuredClone(b.diagnostics) };
  if (command === "get_deletion_items") return { items: [], deletingMeetingIds: [], writeBlocked: false, restartRequired: false, reason: null };
  if (command === "get_audio_deletion_items") return { items: [], writeBlocked: false, restartRequired: false, reason: null };
  if (["get_analysis_jobs", "list_restored_meeting_ids"].includes(command)) return [];
  if (["review_meeting_deletion", "review_meeting_audio_deletion"].includes(command)) {
    const kind = command === "review_meeting_deletion" ? "deletion" : "audio_deletion";
    b.log.push({ command, meetingId: args.meetingId });
    if (b.behavior[args.meetingId] === "refuse") throw `${kind === "deletion" ? "meeting" : "audio"}_deletion_not_started:確認の直前に対象会議の処理が始まりました`;
    if (f.snapshot.busy) throw Error("対象会議の処理の停止を待ってください");
    const p = preview(kind, args.meetingId);
    await start(kind, { phase: kind === "deletion" ? "verifying_delete_scope" : "verifying_audio_delete_scope", busy: true });
    setTimeout(() => void f.changed(kind === "deletion" ? { phase: "ready", busy: false, retryAllowed: true, deletionPreview: p } : { phase: "ready", busy: false, retryAllowed: true, audioDeletionPreview: p }), 30);
    return structuredClone(f.snapshot);
  }
  if (command === "cancel_data_operation" && ["deletion", "audio_deletion"].includes(f.snapshot.kind)) {
    b.log.push({ command, token: args.token });
    if (args.token !== f.snapshot.token) throw Error("停止対象が変更されています");
    await f.changed({ phase: "cancelled", busy: false, retryAllowed: false, deletionPreview: null, audioDeletionPreview: null });
    return structuredClone(f.snapshot);
  }
  if (command === "start_data_operation" && ["deletion", "audio_deletion"].includes(f.snapshot.kind)) {
    const r = args.request, kind = f.snapshot.kind, audio = kind === "audio_deletion";
    const p = audio ? f.snapshot.audioDeletionPreview : f.snapshot.deletionPreview;
    if (!p || r.token !== f.snapshot.token || r.confirmationId !== p.confirmationId || f.snapshot.busy) throw Error("確認が変更されています");
    // 会議の削除は publish だけ。音声のみ削除は、未登録の音声があれば1件ずつの確認と同じ delete_including_unregistered。
    const unregistered = b.behavior[p.meetingId] === "unregistered";
    if (r.action !== (audio && unregistered ? "delete_including_unregistered" : "publish")) throw Error(`まとめての処理が予期しない要求を送りました: ${r.action}`);
    b.log.push({ command, meetingId: p.meetingId, action: r.action });
    const mode = b.behavior[p.meetingId];
    if (mode === "unknown") throw Error("模擬受付応答喪失");
    await f.changed({ phase: audio ? "deleting_audio_files" : "deleting_files", busy: true, retryAllowed: false });
    const finish = async () => {
      if (mode === "fail") { await f.changed({ phase: "failed", busy: false, retryAllowed: true, errorMessage: "ファイルを削除できませんでした。ほかのアプリが使用中の可能性があります。" }); return; }
      if (mode === "attention") {
        const saved = { ...p, phase: "files", pending: true, keepAllowed: false, executeAllowed: false, ...(audio ? { processedFiles: 1, includeUnregisteredRecorded: false } : { processedPaths: 1 }) };
        await f.changed({ phase: "attention", busy: false, attentionRequired: true, errorMessage: "部分削除を保持します。復元していません", ...(audio ? { audioDeletionPreview: saved } : { deletionPreview: saved }) });
        return;
      }
      if (audio) {
        b.audioDeleted.push(p.meetingId); b.audioDeletedIds.add(p.meetingId);
        await f.changed({ phase: "completed", busy: false, retryAllowed: false, errorMessage: null, audioDeletionPreview: { ...p, phase: "completed", pending: false, executeAllowed: false, processedFiles: p.audioFiles, includeUnregisteredRecorded: false, priorDeletionCompleted: false },
          audioDeletionReceipt: { operationId: p.operationId, meetingId: p.meetingId, audioDeleted: true, retained: false, historyRetained: true, restartRequired: false } });
      } else {
        b.deleted.push(p.meetingId); f.meetings = f.meetings.filter(m => m.id !== p.meetingId);
        await f.changed({ phase: "completed", busy: false, retryAllowed: false, errorMessage: null, deletionPreview: { ...p, phase: "completed", pending: false, executeAllowed: false, keepAllowed: false, processedPaths: p.pathCount, rowPhaseCommitted: true },
          restartRequired: mode === "restart",
          deletionReceipt: { operationId: p.operationId, meetingId: p.meetingId, deleted: true, retained: false, restartRequired: mode === "restart" } });
      }
    };
    if (mode === "slow") await new Promise(resolve => { b.release = () => { b.release = null; resolve(); }; });
    setTimeout(() => void finish(), 40);
    return structuredClone(f.snapshot);
  }
  return dataSaveIPC(command, args);
}, { shouldMockEvents: true });
window.bulkFixtureReady = true;
await import("../src/bootstrap.tsx");
