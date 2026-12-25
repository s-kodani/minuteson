// 何もしていないメイン画面は定期照会をせず、イベントで読み直す。
async page => {
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  // 画面が呼ぶコマンドを数え、読み取りやイベント登録の失敗を差し込む。
  await page.addInitScript(()=>{
    const control=window.monReads={counts:{},failRead:new Set(),failListen:new Set(JSON.parse(sessionStorage.getItem("monFailListen")??"[]"))};
    const internals=window.__TAURI_INTERNALS__??={};
    let inner;
    const wrapped=(command,args,options)=>{
      control.counts[command]=(control.counts[command]??0)+1;
      if(control.failRead.has(command))return Promise.reject(Error("模擬読込失敗"));
      if(command==="plugin:event|listen"&&control.failListen.has(args.event))return Promise.reject(Error("模擬登録失敗"));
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
      :event==="session-changed"?await window.__TAURI_INTERNALS__.invoke("get_recording_snapshot"):null;
    await window.__TAURI_INTERNALS__.invoke("plugin:event|emit",{event,payload});
  },event);
  const fail=(command,on)=>page.evaluate(([command,on])=>{window.monReads.failRead[on?"add":"delete"](command);},[command,on]);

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
  const expectIdle=async label=>{
    await reset();
    await page.clock.runFor(60_000);
    for(const [command] of eventOnly)check(await count(command)===0,`${label}: ${command} が定期的に読まれた (${await count(command)})`);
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

  await reset();
  await page.evaluate(()=>window.dispatchEvent(new Event("focus")));
  await page.clock.runFor(300);
  for(const [command] of eventOnly)check(await count(command)>=1,`フォーカスで ${command} を読み直さない`);
  results.push("returning to the window re-reads every target");

  for(const [command,event] of [...eventOnly,...slow.filter(([,event])=>event)]){
    await boot();
    await fail(command,true);await emit(event);await page.clock.runFor(300);await reset();
    await page.clock.runFor(10_000);
    check(await count(command)>=3,`${command} の読込失敗中に確認を続けない (${await count(command)})`);
    await fail(command,false);await page.clock.runFor(5000);
    await expectIdle(`${command} の復旧後`);
  }
  results.push("a failed read is retried at the short interval and the timer stops after recovery");

  const events=["recorder-operation-notices-changed","recording-recovery-changed","data-state-changed","ui-preferences-changed","analysis-preparation-changed","analysis-records-changed"];
  await page.evaluate(events=>sessionStorage.setItem("monFailListen",JSON.stringify(events)),events);
  await boot();await reset();
  await page.clock.runFor(10_000);
  for(const [command] of [...eventOnly,slow[0],slow[1]])check(await count(command)>=3,`イベント登録の失敗中に ${command} を確認しない (${await count(command)})`);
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

  return {passed:results.length,results};
}
