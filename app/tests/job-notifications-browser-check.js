// Current notification UI: Sonner for new events, history in the menu only.
async page => {
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  const host=()=>page.getByRole("complementary",{name:"通知",exact:true});
  const status=text=>host().getByRole("status").filter({hasText:text});
  const alert=text=>host().getByRole("alert").filter({hasText:text});
  // These checks exercise notification state and guarded navigation. WebKit
  // can move the Sonner stack during pointer entry; activate its visible
  // controls by keyboard. Dedicated toast UI tests retain pointer coverage.
  const activateNotice=async control=>{await control.waitFor({state:"visible"});await control.focus();await control.press("Enter");};
  const calls=command=>page.evaluate(command=>window.monBrowserFixture.calls.filter(c=>c.command===command).length,command);
  const boot=async()=>{await page.reload();await page.getByRole("button",{name:"通知一覧",exact:true}).waitFor();await page.waitForFunction(()=>window.monBrowserFixture.calls.some(c=>c.command==="get_analysis_notification_jobs"));};
  // Admission of transcription, speaker separation and minutes is not announced. Manual voice work still is.
  const start=async(patch={},announced=false)=>{const before=await calls("get_analysis_notification_jobs");await page.evaluate(async patch=>{const f=window.monBrowserFixture;f.notificationJobs=[f.makeNotificationJob(patch)];await f.emitNotification();},patch);
    await page.waitForFunction(n=>window.monBrowserFixture.calls.filter(c=>c.command==="get_analysis_notification_jobs").length>n,before);
    if(announced)await status("受け付けました").waitFor();else check(await host().locator(".toast-card").count()===0,"admission was announced");};
  const update=async patch=>{const before=await calls("get_analysis_notification_jobs");await page.evaluate(async patch=>{const f=window.monBrowserFixture;Object.assign(f.notificationJobs[0],{updatedAt:Date.now()},patch);await f.emitNotification();},patch);await page.waitForFunction(n=>window.monBrowserFixture.calls.filter(c=>c.command==="get_analysis_notification_jobs").length>n,before);};
  const dismiss=async()=>{
    const cards=host().locator('[data-sonner-toast]:not([data-removed=true]) .toast-card');
    if(await cards.count()===0)return;
    await cards.first().getByRole("button",{name:/通知を閉じる$/}).waitFor({state:"visible"});
    // Dismiss by stable identity: removing a card shifts nth-based locators,
    // while Sonner may retain the removed card during its exit animation.
    const ids=await cards.evaluateAll(items=>items.map(item=>item.getAttribute("data-toast-id")));
    for(const id of ids){
      const selector=`.toast-card[data-toast-id=${JSON.stringify(id)}]`;
      const active=host().locator(`[data-sonner-toast]:not([data-removed=true]) ${selector}`);
      if(await active.count()===0)continue;
      await activateNotice(active.getByRole("button",{name:/通知を閉じる$/}));
      await host().locator(selector).waitFor({state:"hidden"});
    }
    await cards.waitFor({state:"hidden"});
  };
  const noWork=async()=>check(await page.evaluate(()=>!window.monBrowserFixture.calls.some(c=>/^(start_|retry_|resume_analysis|cancel_analysis|regenerate_|publish_|adopt_|restore_)/.test(c.command))),"notification executed work");
  const history=()=>page.getByRole("dialog",{name:"通知一覧",exact:true});
  const openHistory=async()=>{await page.getByRole("button",{name:"通知一覧",exact:true}).click();await history().waitFor();};
  const closeHistory=async()=>{await history().getByRole("button",{name:"通知一覧を閉じる",exact:true}).click();await history().waitFor({state:"hidden"});};

  await boot();
  await page.evaluate(async()=>{const f=window.monBrowserFixture;f.notificationJobs=[f.makeNotificationJob({state:"succeeded",createdAt:1,updatedAt:2,outputAnalysisId:"historical"})];await f.emitNotification({state:"succeeded",outputAnalysisId:"forged-event"});});
  check(await host().locator(".toast-card").count()===0&&await calls("get_analysis_notification_output")===0,"historical/event payload announced success");
  results.push("historical success and forged event payload never announce completion");

  await boot();await start();await dismiss();
  await page.getByRole("button",{name:"設定",exact:true}).click();
  await update({state:"succeeded",completedUnits:2,outputAnalysisId:"exact-output"});await status("処理が完了しました").waitFor();
  const completedCard=host().locator(".toast-card").filter({hasText:"処理が完了しました"});
  const savedId=await completedCard.getAttribute("data-toast-id");
  await page.evaluate(()=>window.monBrowserFixture.emitNotification({id:"foreign",state:"succeeded"}));
  check(await completedCard.getAttribute("data-toast-id")===savedId&&await calls("get_analysis_notification_output")===1,"completion was not verified exactly once");
  await activateNotice(completedCard.getByRole("button",{name:"会議を開く",exact:true}));
  await page.getByRole("heading",{name:"会議A",exact:true}).waitFor();await noWork();
  results.push("verified completion notifies once across navigation and opens only its own meeting");

  for(const mode of ["lost","foreign","hidden"]){
    await boot();await start();await dismiss();await page.evaluate(mode=>window.monBrowserFixture.notificationProofMode=mode,mode);
    await update({state:"succeeded",outputAnalysisId:"unverified"});await page.clock.runFor(500);
    check(await status("処理が完了しました").count()===0,"unverified output announced completion");
    check(await alert("解析通知の読込・結果確認").count()===0,"automatic output verification notified");
    await openHistory();
    check(await history().locator(".toast-card").filter({hasText:"解析通知の読込・結果確認"}).count()===0,"automatic verification entered history");
    await closeHistory();
    await page.evaluate(async()=>{window.monBrowserFixture.notificationProofMode="valid";await window.monBrowserFixture.emitNotification();});
    await status("処理が完了しました").waitFor();await noWork();
    results.push(mode+" proof holds completion; recovered read verifies the exact output without diagnostic notification history");
  }

  await boot();await start();await dismiss();await update({state:"failed",errorCode:"engine_failed"});
  await alert("engine_failed").waitFor();
  await activateNotice(host().getByRole("button",{name:"エラー通知を閉じる",exact:true}));
  await page.getByRole("button",{name:"設定",exact:true}).click();await openHistory();
  check(await history().locator(".toast-card").filter({hasText:"engine_failed"}).count()===1,"failure history duplicated or disappeared");
  check(await page.getByRole("region",{name:"解析の通知と要対応状態",exact:true}).count()===0,"removed inline history returned");
  await closeHistory();await page.evaluate(()=>window.monBrowserFixture.emitNotification());
  await alert("engine_failed").waitFor({state:"hidden"});
  check(await alert("engine_failed").count()===0,"dismissed event was renotified");await noWork();
  results.push("failure remains once in menu history after dismissal/navigation; repeated reads do not renotify");

  await boot();await start();await dismiss();await page.evaluate(()=>window.monBrowserFixture.notificationProofMode="delay");
  await update({state:"succeeded",outputAnalysisId:"delayed-output"});await page.waitForFunction(()=>!!window.monBrowserFixture.releaseNotificationProof);
  await page.evaluate(async()=>{const f=window.monBrowserFixture;await Promise.all(Array.from({length:8},()=>f.emitNotification({outputAnalysisId:"forged"})));});
  check(await calls("get_analysis_notification_output")===1&&await status("処理が完了しました").count()===0,"in-flight proof duplicated or completed early");
  await page.evaluate(()=>{const f=window.monBrowserFixture;f.notificationProofMode="valid";f.releaseNotificationProof();});
  await status("処理が完了しました").waitFor();check(await calls("get_analysis_notification_output")===1,"proof repeated after invalidations");await noWork();
  results.push("rapid invalidations coalesce around one pending exact-output proof");

  await boot();await start();await dismiss();
  await page.clock.pauseAt(new Date(await page.evaluate(()=>Date.now())+100));
  await page.evaluate(()=>{
    const f=window.monBrowserFixture;
    f.notificationProofMode="delay";
    Object.assign(f.notificationJobs[0],{state:"succeeded",updatedAt:Date.now(),completedUnits:2,outputAnalysisId:"missed-event"});
  });
  check(await calls("get_analysis_notification_output")===0,"eventless completion received an early output read");
  await page.clock.runFor(30000);
  check(await calls("get_analysis_notification_output")===1,"periodic read missed completion within thirty seconds");
  check(await status("処理が完了しました").count()===0,"unverified polled output announced completion");
  await page.evaluate(()=>window.monBrowserFixture.releaseNotificationProof());
  await page.clock.runFor(100);
  await status("処理が完了しました").waitFor();
  await page.clock.resume();
  results.push("a missing job event is recovered within thirty seconds and announces completion after output verification");

  for(const kind of ["transcription","diarization","minutes_generation"]){
    await boot();await start({kind});await update({state:"running"});await update({state:"pausing"});
    await update({state:"paused",pauseReason:"recording"});await update({state:"queued",pauseReason:null});
    await update({state:"paused",pauseReason:"user"});await update({state:"cancelled",pauseReason:null});
    await page.clock.runFor(500);
    check(await host().locator(".toast-card").count()===0,kind+" progress, pause, resume or cancellation was announced");
    await openHistory();check(await history().locator(".toast-card").count()===0,kind+" progress entered history");await closeHistory();await noWork();
    results.push(kind+" admission, pause, resume and cancellation stay silent");
  }
  await boot();await start({kind:"voice_matching"},true);await dismiss();await update({state:"pausing"});
  check(await status("一時停止しました").count()===0,"pause request treated as checkpoint");
  await update({state:"paused",pauseReason:"recording"});await status("録音・取り込み優先").waitFor();await dismiss();
  await update({state:"cancelled",pauseReason:null});await status("取り消しました。現在版は保持").waitFor();await noWork();
  results.push("manual voice matching keeps its admission, checkpoint pause and cancellation notices");

  for(const kind of ["diarization","minutes_generation"]){
    await boot();await start({kind,meetingId:"meeting-1",meetingTitle:"会議B"});await dismiss();
    await page.evaluate(kind=>window.monBrowserFixture.notificationPublication=kind==="minutes_generation"?"markdown":"committed",kind);
    await update({state:"succeeded",completedUnits:2,totalUnits:2,outputAnalysisId:kind==="diarization"?"diar-output":null});
    await status(kind==="diarization"?"話者分離が完了しました":"議事録を保存しました").waitFor();await noWork();
    results.push(kind+" verifies its own meeting and output format");
  }

  // Speaker separation is announced once, after the automatic completion and matching that follow it.
  const followUps=state=>page.evaluate(async state=>{const f=window.monBrowserFixture,diar=f.notificationJobs.find(job=>job.id==="diar-job"),stamp={running:1,succeeded:2,failed:3}[state];
    const work=(id,kind,offset,hash)=>f.makeNotificationJob({id,kind,meetingId:"meeting-1",meetingTitle:"会議B",followUpOf:"diar-job",operationId:"op-"+id,state,totalUnits:1,completedUnits:state==="succeeded"?1:0,errorCode:state==="failed"?"engine_failed":null,createdAt:diar.createdAt+offset,updatedAt:diar.updatedAt+offset+stamp,specHash:hash.repeat(64),inputHash:hash.repeat(64)});
    f.notificationJobs=[work("matching-job","voice_matching",2,"d"),work("completion-job","speaker_completion",1,"e"),diar];await f.emitNotification();},state);
  const nothingShown=async message=>{await page.clock.runFor(500);check(await host().locator(".toast-card").count()===0,message);};
  await boot();await start({id:"diar-job",kind:"diarization",meetingId:"meeting-1",meetingTitle:"会議B"});
  await page.evaluate(()=>{const f=window.monBrowserFixture;f.notificationPublication="committed";f.notificationFollowUp="pending";});
  await update({state:"succeeded",completedUnits:2,totalUnits:2,outputAnalysisId:"diar-output"});
  await page.waitForFunction(()=>window.monBrowserFixture.calls.some(c=>c.command==="get_analysis_notification_output"));
  await nothingShown("speaker separation was announced before its automatic follow-up finished");
  await followUps("running");await nothingShown("automatic follow-up start was announced");
  await followUps("succeeded");await nothingShown("automatic follow-up success was announced by itself");
  await page.evaluate(async()=>{window.monBrowserFixture.notificationFollowUp="completed";await window.monBrowserFixture.emitNotification();});
  await status("話者分離が完了しました").waitFor();
  check(await host().locator(".toast-card").count()===1&&await host().getByText(/話者補完|声の照合/).count()===0,"follow-up work was announced separately");
  await page.evaluate(()=>window.monBrowserFixture.emitNotification());await page.clock.runFor(500);
  check(await host().locator(".toast-card").count()===1,"speaker separation completion was repeated");await noWork();
  results.push("speaker separation notifies once after its automatic completion and matching finish");

  await boot();await start({id:"diar-job",kind:"diarization",meetingId:"meeting-1",meetingTitle:"会議B"});
  await page.evaluate(()=>{const f=window.monBrowserFixture;f.notificationPublication="committed";f.notificationFollowUp="pending";});
  await update({state:"succeeded",completedUnits:2,totalUnits:2,outputAnalysisId:"diar-output"});
  await followUps("failed");
  await page.evaluate(async()=>{window.monBrowserFixture.notificationFollowUp="failed";await window.monBrowserFixture.emitNotification();});
  await alert("話者分離：失敗。 話者補完：engine_failed").waitFor();
  check(await host().getByText("話者分離が完了しました").count()===0,"failed follow-up still announced success");
  await openHistory();
  for(const label of ["話者補完","声の照合"])check(await history().locator(".toast-card").filter({hasText:`「会議B」の話者分離：失敗。 ${label}：engine_failed`}).count()===1,label+" failure is not reported under speaker separation");
  check(await history().locator(".toast-card").filter({hasText:"完了しました"}).count()===0,"failed follow-up kept a success in history");
  await closeHistory();
  results.push("a failed automatic follow-up reports the error under speaker separation without a success notice");

  await boot();await start({kind:"minutes_generation"});await dismiss();
  await page.evaluate(()=>{const f=window.monBrowserFixture;f.notificationPublication="markdown";f.notificationWarnings=[];});
  await update({state:"succeeded",completedUnits:2,totalUnits:2,outputAnalysisId:null});
  const success=host().locator(".toast-success").filter({hasText:"議事録を保存しました"});await success.waitFor();
  check(await host().locator(".toast-warning").filter({hasText:"書式や根拠リンク"}).count()===0,"format check warning survived");
  check(await host().locator(".toast-error").count()===0,"free format appears as an error");
  const noticeId=await success.getAttribute("data-toast-id");
  await page.evaluate(()=>window.monBrowserFixture.emitNotification());
  check(await success.getAttribute("data-toast-id")===noticeId,"success duplicated on refresh");
  await noWork();
  results.push("minutes with a clean receipt display the ordinary save notice");

  await boot();await start({kind:"diarization",meetingId:"meeting-1",meetingTitle:"会議B"});await dismiss();
  await page.evaluate(()=>{const f=window.monBrowserFixture;f.notificationPublication="committed";f.notificationWarnings=["認識できない区間があります"];});
  await update({state:"succeeded",completedUnits:2,totalUnits:2,outputAnalysisId:"diar-output"});
  const done=host().locator(".toast-success").filter({hasText:"「会議B」の話者分離が完了しました"});
  await done.waitFor();
  check(await host().locator(".toast-warning").count()===0&&await host().getByText("要確認").count()===0,"speaker separation completion showed review details");
  await page.evaluate(()=>window.monBrowserFixture.emitNotification());
  check(await done.count()===1&&await calls("get_analysis_notification_output")===1,"completion duplicated on refresh");
  results.push("speaker separation with review details displays one ordinary completion and no duplicate notice");

  await boot();await page.getByRole("button",{name:"会議A",exact:true}).click();
  await page.getByRole("button",{name:"00:00:00の発言を編集",exact:true}).click();
  const field=page.getByRole("textbox",{name:"00:00:00の発言",exact:true});await field.fill("通知で失われない本文");
  await page.evaluate(()=>window.monBrowserFixture.failSave=true);
  await page.evaluate(async()=>{const f=window.monBrowserFixture;f.notificationJobs=[f.makeNotificationJob({meetingId:"meeting-1",meetingTitle:"会議B",state:"failed",errorCode:"engine_failed"})];await f.emitNotification();});
  await alert("engine_failed").waitFor();
  await activateNotice(host().getByRole("button",{name:"会議を開く",exact:true}));
  // Saving and guarded navigation can publish two errors and replace the
  // front card. Wait for the exact result, then use the notification shortcut
  // to expand/read the stack without hovering a front card that is changing.
  await host().locator(".toast-card").filter({hasText:"編集内容はこの画面に保持"}).waitFor({state:"attached"});
  await page.keyboard.press("Alt+t");
  await alert("編集内容はこの画面に保持").waitFor();
  check(await field.inputValue()==="通知で失われない本文"&&await page.getByRole("heading",{name:"会議A",exact:true}).isVisible(),"notification navigation discarded unsaved input");await noWork();
  results.push("notification navigation respects failed edit saving and retains original meeting/input");

  await boot();await page.evaluate(()=>window.monBrowserFixture.emitWorkerError("模擬ワーカー停止"));
  await alert("模擬ワーカー停止").waitFor();
  check(!(await alert("模擬ワーカー停止").innerText()).includes("再起動後"),"ordinary generation error acquired a restart recommendation");
  await activateNotice(host().getByRole("button",{name:"エラー通知を閉じる",exact:true}));
  await page.getByRole("button",{name:"設定",exact:true}).click();await openHistory();
  check(await history().locator(".toast-card").filter({hasText:"模擬ワーカー停止"}).count()===1,"worker failure history lost");
  await closeHistory();await noWork();
  results.push("worker failure remains in menu history without automatic recovery/execution");

  await boot();await page.evaluate(()=>window.monBrowserFixture.emitWorkerError("ワーカー停止。再起動後にジョブ状態を確認してください。"));
  await alert("再起動後にジョブ状態を確認してください。").waitFor();await noWork();
  results.push("explicit native restart guidance is preserved without adding generic guidance");

  await boot();await page.evaluate(async()=>{const f=window.monBrowserFixture;f.notificationJobs=Array.from({length:55},(_,i)=>f.makeNotificationJob({meetingId:"historical-"+i,meetingTitle:"履歴会議"+i,createdAt:1,updatedAt:2,state:"failed",errorCode:"engine-"+i}));await f.emitNotification();});
  await page.waitForFunction(()=>window.monBrowserFixture.notifications().length===0);
  await openHistory();await page.waitForFunction(()=>document.querySelectorAll(".notifications-popover:popover-open [data-history-id]").length===55);
  check(await history().locator("[data-history-id]").count()===55,"historical failures not available in history");
  await history().getByRole("button",{name:"エラー通知を削除",exact:true}).first().click();
  await page.waitForFunction(()=>document.querySelectorAll(".notifications-popover:popover-open [data-history-id]").length===54);
  await page.evaluate(()=>window.monBrowserFixture.emitNotification());
  check(await history().locator("[data-history-id]").count()===54,"deleted history returned on read");await noWork();
  results.push("55 historical failures stay quiet and accessible; menu deletion does not reappear on refresh");

  // 進み具合だけの通知は、その中身で表示を更新し、一覧を読み直さない。
  const frames=completed=>({phase:"reazon_continuous",completed,total:16000,phaseCompleted:1,phaseTotal:16000});
  await boot();await start({state:"running",executionProgress:frames(1600)});
  await page.getByRole("button",{name:"ジョブ一覧",exact:true}).click();
  const content=page.locator("main.content"),shows=text=>content.getByText(text).first().waitFor();
  await shows("1,600 / 16,000 フレーム");
  await page.clock.pauseAt(new Date(await page.evaluate(()=>Date.now())+100));
  const progress=patch=>page.evaluate(patch=>{const f=window.monBrowserFixture;return f.emitJobProgress({...f.notificationJobs[0],...patch});},patch);
  const reads=await calls("get_analysis_notification_jobs");
  for(let step=2;step<=6;step++)await progress({executionProgress:frames(step*1600)});
  await shows("9,600 / 16,000 フレーム");
  // ウィンドウを隠している間の通知も反映する。
  await page.evaluate(()=>{Object.defineProperty(document,"visibilityState",{configurable:true,value:"hidden"});document.dispatchEvent(new Event("visibilitychange"));});
  await progress({executionProgress:frames(11200)});
  await page.evaluate(()=>{delete document.visibilityState;});
  await shows("11,200 / 16,000 フレーム");
  // 一覧にまだ無い処理、状態の違う処理の通知は使わない。
  await progress({id:"unknown-job",executionProgress:frames(14400)});
  await progress({state:"pausing",executionProgress:frames(14400)});
  check(await content.getByText("11,200 / 16,000 フレーム").count()===1&&await content.getByText("14,400").count()===0,"a progress event for another job or state was shown");
  // 進み具合の表示を終えた通知では、前の数値を残さない。
  await progress({executionProgress:undefined});
  await content.getByText("フレーム").first().waitFor({state:"hidden"});
  check(await calls("get_analysis_notification_jobs")===reads,`progress events reread the jobs ${await calls("get_analysis_notification_jobs")-reads} times`);
  results.push("progress events update the job list without rereading it, also while hidden");
  return {passed:results.length,results};
}
