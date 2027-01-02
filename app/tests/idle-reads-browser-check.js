// 何もしていないメイン画面は定期照会をせず、イベントで読み直す。
async page => {
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  // 画面が呼ぶコマンドを数え、読み取りやイベント登録の失敗を差し込む。
  await page.addInitScript(()=>{
    const control=window.monReads={counts:{},capture:undefined,jobs:undefined,failRead:new Set(),failListen:new Set(JSON.parse(sessionStorage.getItem("monFailListen")??"[]"))};
    const internals=window.__TAURI_INTERNALS__??={};
    let inner;
    const wrapped=(command,args,options)=>{
      control.counts[command]=(control.counts[command]??0)+1;
      if(control.failRead.has(command))return Promise.reject(Error("模擬読込失敗"));
      if(command==="plugin:event|listen"&&control.failListen.has(args.event))return Promise.reject(Error("模擬登録失敗"));
      if(command==="get_capture_test_snapshot"&&control.capture!==undefined)return Promise.resolve(structuredClone(control.capture));
      if(command==="list_data_jobs"&&control.jobs)return Promise.resolve(structuredClone(control.jobs));
      return inner(command,args,options);
    };
    Object.defineProperty(internals,"invoke",{configurable:true,enumerable:true,get:()=>inner&&wrapped,set:value=>{inner=value;}});
  });
  const boot=async()=>{
    await page.reload();
    await page.getByRole("button",{name:"通知一覧",exact:true}).waitFor();
    await page.clock.runFor(5000);
  };
  const reset=()=>page.evaluate(()=>{window.monReads.counts={};});
  const count=command=>page.evaluate(command=>window.monReads.counts[command]??0,command);
  const emit=event=>page.evaluate(async event=>{
    const payload=event==="data-operation-changed"?await window.__TAURI_INTERNALS__.invoke("get_data_operation")
      :event==="session-changed"?await window.__TAURI_INTERNALS__.invoke("get_recording_snapshot")
      // 会議の詳細を開いている間の受け手は、ジョブと会議のIDを読む。
      :event==="analysis-job-changed"?{id:"job",meetingId:"meeting-0",kind:"minutes_generation",state:"succeeded"}
      :event==="analysis-version-changed"?"meeting-0":null;
    await window.__TAURI_INTERNALS__.invoke("plugin:event|emit",{event,payload});
  },event);
  const fail=(command,on)=>page.evaluate(([command,on])=>{window.monReads.failRead[on?"add":"delete"](command);},[command,on]);
  const focus=()=>page.evaluate(()=>window.dispatchEvent(new Event("focus")));

  // [コマンド, 読み直しの合図]
  const eventOnly=[
    ["get_recorder_operation_notices","recorder-operation-notices-changed"],
    ["get_recording_recovery","recording-recovery-changed"],
    ["get_data_operation_availability","data-state-changed"],
    ["get_data_operation","data-state-changed"],
    ["get_storage_write_state","data-state-changed"],
    ["list_data_jobs","data-state-changed"],
    ["get_ui_preferences","ui-preferences-changed"],
    ["get_analysis_preparations","analysis-preparation-changed"],
  ];
  const slow=[
    ["get_analysis_notification_jobs","analysis-job-changed"],
    ["get_ready_analysis_flows","analysis-flow-changed"],
    ["get_recording_snapshot",null],
  ];
  // 合図で読み直さない対象。取り込みは通知の中身を使い、収音テストは通知を持たない。
  const unread=["get_audio_import","get_capture_test_snapshot"];
  const expectIdle=async label=>{
    await reset();
    await page.clock.runFor(60_000);
    for(const command of [...eventOnly.map(([command])=>command),...unread])check(await count(command)===0,`${label}: ${command} が定期的に読まれた (${await count(command)})`);
    for(const [command] of slow){const n=await count(command);check(n>=1&&n<=3,`${label}: ${command} は30秒間隔のはずが60秒で${n}回`);}
  };

  await boot();
  await expectIdle("起動後");
  results.push("healthy idle window reads nothing on a timer except the 30 second checks");

  for(const [command,event] of [...eventOnly,...slow.filter(([,event])=>event),
    ["get_analysis_notification_jobs","analysis-records-changed"],["get_ready_analysis_flows","analysis-records-changed"]]){
    await reset();await emit(event);await page.clock.runFor(300);
    check(await count(command)>=1,`${event} で ${command} を読み直さない`);
  }
  results.push("each native event re-reads its target");

  // 同じ処理の変化は2つの合図で続けて届くため、通知の読み出しは1回にまとめる。
  await reset();await emit("analysis-job-changed");await page.clock.runFor(200);
  await emit("analysis-records-changed");await page.clock.runFor(1000);
  check(await count("get_analysis_notification_jobs")===1,`同じ変化の合図で通知を読み直す回数が1回でない (${await count("get_analysis_notification_jobs")})`);
  results.push("a job change and its record change re-read notifications once");

  await reset();
  await focus();
  await page.clock.runFor(300);
  for(const command of [...eventOnly.map(([command])=>command),...unread])check(await count(command)>=1,`フォーカスで ${command} を読み直さない`);
  results.push("returning to the window re-reads every target");

  for(const [command,event] of [...eventOnly,...slow.filter(([,event])=>event),...unread.map(command=>[command,null])]){
    await boot();
    await fail(command,true);await (event?emit(event):focus());await page.clock.runFor(300);await reset();
    await page.clock.runFor(10_000);
    check(await count(command)>=3,`${command} の読込失敗中に確認を続けない (${await count(command)})`);
    await fail(command,false);await page.clock.runFor(5000);
    await expectIdle(`${command} の復旧後`);
  }
  results.push("a failed read is retried at the short interval and the timer stops after recovery");

  const events=["recorder-operation-notices-changed","recording-recovery-changed","data-state-changed","ui-preferences-changed","analysis-preparation-changed","analysis-records-changed","audio-import-changed"];
  await page.evaluate(events=>sessionStorage.setItem("monFailListen",JSON.stringify(events)),events);
  await boot();await reset();
  await page.clock.runFor(10_000);
  for(const command of [...eventOnly,slow[0],slow[1],["get_audio_import"]].map(([command])=>command))check(await count(command)>=3,`イベント登録の失敗中に ${command} を確認しない (${await count(command)})`);
  await page.evaluate(()=>{sessionStorage.removeItem("monFailListen");window.monReads.failListen.clear();});
  await page.clock.runFor(5000);
  await expectIdle("登録の復旧後");
  results.push("a failed event registration polls until registration succeeds");

  await boot();
  await page.evaluate(async()=>{
    const {confirmations}=await import("/src/confirmation-service.ts");
    void confirmations.request({},null,null,{title:"確認",message:"確認",confirmLabel:"実行",action:async()=>{}});
    window.monCloseConfirmation=()=>confirmations.cancel(confirmations.getSnapshot().id);
  });
  await page.evaluate(async()=>{const f=window.monBrowserFixture;f.seedRegeneration();await f.finishRegeneration();});
  await page.clock.runFor(1000);
  check(await count("publish_regenerated_transcription")===0,"確認画面を開いたまま反映した");
  await reset();
  await page.evaluate(()=>window.monCloseConfirmation());
  await page.clock.runFor(200);
  check(await count("publish_regenerated_transcription")===1,"確認画面を閉じた直後に反映しない");
  results.push("a publication deferred by a confirmation runs as soon as it closes");

  // 進み具合だけの変化は通知の中身で足りる。状態の変化と、一覧にない処理は読み直す。
  const backupOperation="8f0b3f3a-81cd-4e4c-89a1-0147d66396e9";
  const backup=(revision,completed)=>({revision,token:backupOperation,kind:"backup",phase:"publishing",busy:true,
    progress:{stage:"writing_backup",completed,total:100,unit:"files"},
    backupPreview:null,restorePreview:null,backupReceipt:null,restoreReceipt:null,restartRequired:false,errorMessage:null,attentionRequired:false,retryAllowed:false});
  const notify=async(snapshot,listed=snapshot)=>{
    await page.evaluate(([payload,listed])=>{
      window.monReads.jobs=listed?[{snapshot:listed,startedAtMs:1000,finishedAtMs:null}]:[];
      return window.__TAURI_INTERNALS__.invoke("plugin:event|emit",{event:"data-operation-changed",payload});
    },[snapshot,listed]);
    await page.clock.runFor(300);
  };
  const common=page.getByRole("region",{name:"進行中の処理",exact:true});
  const shown=async percent=>{
    await common.waitFor();
    const disclosure=common.locator(".progress-disclosure");
    if(await disclosure.getAttribute("aria-expanded")!=="true")await disclosure.click();
    await common.getByText(`${percent}%`,{exact:true}).waitFor();
  };
  await boot();await reset();
  await notify(backup(10,10));
  check(await count("list_data_jobs")>=1,"処理の始まりで一覧を読み直さない");
  await shown(10);await reset();
  for(const [revision,completed] of [[11,20],[12,30],[13,40]]){await notify(backup(revision,completed),backup(10,10));await shown(completed);}
  check(await count("list_data_jobs")===0,`進み具合だけの通知で処理の一覧を読み直した (${await count("list_data_jobs")})`);
  await emit("data-state-changed");await page.clock.runFor(300);
  await shown(40);
  await reset();
  await notify({...backup(14,40),phase:"cancelling"});
  check(await count("list_data_jobs")>=1,"状態の変化で処理の一覧を読み直さない");
  await boot();await notify(backup(20,10),null);await reset();
  await notify(backup(21,20));
  check(await count("list_data_jobs")===1,"一覧にない処理の進み具合で一覧を読み直さない");
  await shown(20);
  results.push("data operation progress updates its row without re-reading the list");

  const imported={revision:100,phase:"saving",busy:true,recordingBlocked:false,token:"import",fileName:"会議.wav",info:null,sourceBytes:null,requiredBytes:null,availableBytes:null,completed:0,saved:null,errorMessage:null};
  await boot();await reset();
  await page.evaluate(payload=>window.__TAURI_INTERNALS__.invoke("plugin:event|emit",{event:"audio-import-changed",payload}),imported);
  await page.getByRole("button",{name:"取り込みを取り消す",exact:true}).waitFor();
  check(await count("get_audio_import")===0,"取り込みの通知の中身を使わずに読み直した");
  results.push("the audio import notification is applied without another read");

  await boot();await fail("select_audio_import",true);await reset();
  await page.getByRole("button",{name:"音声を取り込む",exact:true}).click();
  await page.clock.runFor(300);
  check(await count("get_audio_import")===1,`受付の応答が失われた後に読み直さない (${await count("get_audio_import")})`);
  results.push("a lost import command reply re-reads the state once");

  // 会議の詳細。解析の状態と議事録の画面も、合図があるときと失敗している間だけ読む。
  // [コマンド, 読み直しの合図]
  const detail=[
    ["get_analysis_flow","analysis-records-changed"],
    ["get_analysis_flow","analysis-job-changed"],
    ["get_analysis_flow","analysis-flow-changed"],
    ["get_analysis_jobs","analysis-records-changed"],
    ["get_analysis_jobs","analysis-job-changed"],
    ["get_minutes_markdown","analysis-version-changed"],
    ["get_minutes_source","analysis-version-changed"],
    ["get_minutes_preferences","model-inventory-changed"],
  ];
  const detailReads=[...new Set(detail.map(([command])=>command)),"get_meeting_audio_summary","get_current_analysis","get_transcript_draft"];
  const openMinutes=async()=>{
    await boot();
    await page.getByRole("button",{name:"会議A",exact:true}).click();
    await page.getByRole("tab",{name:"議事録",exact:true}).click();
    await page.getByRole("button",{name:"議事録を生成",exact:true}).waitFor();
    await page.clock.runFor(5000);
  };
  const expectIdleDetail=async label=>{
    await reset();
    await page.clock.runFor(60_000);
    for(const command of detailReads)check(await count(command)===0,`${label}: ${command} が定期的に読まれた (${await count(command)})`);
  };
  await openMinutes();
  await expectIdleDetail("会議の詳細");
  results.push("an idle meeting detail reads neither the analysis state nor the minutes on a timer");
  for(const [command,event] of detail){
    await reset();await emit(event);await page.clock.runFor(300);
    check(await count(command)>=1,`${event} で ${command} を読み直さない`);
  }
  await reset();await focus();await page.clock.runFor(300);
  for(const command of new Set(detail.map(([command])=>command)))check(await count(command)>=1,`フォーカスで ${command} を読み直さない`);
  results.push("each native event and window focus re-reads the meeting detail");
  for(const [command,event] of [["get_analysis_flow","analysis-records-changed"],["get_analysis_jobs","analysis-records-changed"],["get_minutes_source","analysis-version-changed"],["get_minutes_markdown","analysis-version-changed"],["get_minutes_preferences","model-inventory-changed"]]){
    await openMinutes();
    await fail(command,true);await emit(event);await page.clock.runFor(300);await reset();
    await page.clock.runFor(10_000);
    check(await count(command)>=3,`${command} の読込失敗中に確認を続けない (${await count(command)})`);
    await fail(command,false);await page.clock.runFor(5000);
    await expectIdleDetail(`${command} の復旧後`);
  }
  results.push("a failed meeting detail read is retried and the timer stops after recovery");
  await page.evaluate(()=>sessionStorage.setItem("monFailListen",JSON.stringify(["analysis-records-changed","analysis-version-changed"])));
  await openMinutes();await reset();
  await page.clock.runFor(10_000);
  for(const command of ["get_analysis_flow","get_analysis_jobs","get_minutes_source","get_minutes_markdown"])check(await count(command)>=3,`イベント登録の失敗中に ${command} を確認しない (${await count(command)})`);
  await page.evaluate(()=>{sessionStorage.removeItem("monFailListen");window.monReads.failListen.clear();});
  await page.clock.runFor(5000);
  await expectIdleDetail("会議の詳細の登録の復旧後");
  results.push("the meeting detail polls until a failed event registration succeeds");

  // 収音テストはこの画面からしか始まらない。進行中と後片付け待ちの間だけ確認を続ける。
  const run={schemaVersion:1,revision:1,runId:"8f0b3f3a-81cd-4e4c-89a1-0147d66396e9",phase:"preparing",busy:true,microphoneUid:"USB input",microphoneName:null,microphone:null,system:null,cleanupPending:false,errorMessage:null};
  const capture=value=>page.evaluate(value=>{window.monReads.capture=value;},value);
  const polled=async label=>{await reset();await page.clock.runFor(5000);const n=await count("get_capture_test_snapshot");check(n>=8,`${label}: 500ms の確認を続けない (${n})`);};
  const stopped=async label=>{await page.clock.runFor(1000);await reset();await page.clock.runFor(10_000);const n=await count("get_capture_test_snapshot");check(n===0,`${label}: 確認が止まらない (${n})`);};
  await boot();
  await capture(run);await focus();await page.clock.runFor(100);
  await polled("テストの進行中");
  await capture({...run,revision:2,phase:"error",busy:false,cleanupPending:true,errorMessage:"回収が未完了"});
  await polled("一時音声の後片付け待ち");
  await capture(null);
  await stopped("後片付けの完了後");
  results.push("the capture test is polled only while running or awaiting cleanup");

  return {passed:results.length,results};
}
