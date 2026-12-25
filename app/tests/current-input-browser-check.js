// Current live-input telemetry through the production provider and synthetic IPC.
// No native capture, microphone, or PC audio is accessed.
async (page, _capturePath, detailUI) => {
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  await detailUI.routeFixture(page.context(), "application-close-browser-fixture.js");
  const states=(mic,system)=>page.waitForFunction(([m,s])=>document.querySelector('[data-input-kind="microphone"]')?.dataset.inputState===m&&document.querySelector('[data-input-kind="system"]')?.dataset.inputState===s,[mic,system]);
  const set=(mic,system)=>page.evaluate(([microphone,system])=>{
    const f=window.closeFixture,id=f.recording.sessionId;
    f.queueState={lanes:{microphone:[],system:[]},closed:{},loss:{microphone:0,system:0}};
    f.inputStatus={schemaVersion:4,ownerId:id,revision:(f.inputStatus?.revision??0)+1,reportAgeMs:0,microphone,system,notices:[],noticeLoss:f.queueState.loss};
  },[mic,system]);
  const binding=(state="connected",sourceEpoch=1,interruptions=0,reason=null)=>({state,sourceEpoch,interruptions,reason});
  try{
    await page.goto("http://127.0.0.1:1420/");await page.waitForFunction(()=>!!window.closeFixture);
    await page.getByRole("button",{name:"新しい録音",exact:true}).click();
    await page.getByRole("button",{name:"録音を開始",exact:true}).click();
    const dialog=page.getByRole("dialog",{name:"選択した会議の録音を開始しますか？",exact:true});await dialog.getByRole("button",{name:"録音を開始する",exact:true}).click();await dialog.waitFor({state:"hidden"});
    await page.evaluate(()=>{window.closeFixture.refreshInputStatus=true;return window.closeFixture.recordChanged({phase:"recording",microphoneConnected:true,systemAudioConnected:true});});
    await states("unknown","unknown");results.push("legacy connected flags do not create a live input claim");
    await set(binding(),binding());await states("connected","connected");results.push("current telemetry binds both live tracks");
    await set(binding("disconnected",1,1,"device_disconnected"),binding("disconnected",1,1,"stream_stopped"));await states("disconnected","disconnected");
    check((await page.locator('[data-input-kind="microphone"]').innerText()).includes("選択した機器が未接続"),"microphone reason missing");
    check((await page.locator('[data-input-kind="system"]').innerText()).includes("取得処理が停止"),"system reason missing");
    results.push("each disconnected input retains its own cause without an invented save claim");
    await set(binding("connected",2,1),binding("connected",2,1));await states("connected","connected");results.push("both tracks recover only with new source epochs");
    for(let epoch=3;epoch<=5;epoch++){
      await set(binding("disconnected",epoch-1,epoch-1,"device_disconnected"),binding("disconnected",epoch-1,epoch-1,"stream_stopped"));await states("disconnected","disconnected");
      await set(binding("connected",epoch,epoch-1),binding("connected",epoch,epoch-1));await states("connected","connected");
    }
    check(await page.evaluate(()=>window.closeFixture.notificationHistory().length===0),"route changes created input notifications");
    check(await page.evaluate(()=>window.closeFixture.calls.every(c=>!["receive_recording_input_notice","render_recording_input_notice","close_recording_input_notice"].includes(c.command))),"main status still depends on notification delivery");
    results.push("repeated route changes restore connected status without input notifications or delivery IO");
    // The helper writes every 500 ms and the screen reads every 500 ms, so a short gap is normal. A gap of about
    // 1.2 s keeps the last reported state; only a gap of more than 5 s says the update cannot be confirmed.
    const inputs=page.locator('[data-input-kind="microphone"], [data-input-kind="system"]');
    const label=kind=>page.locator(`[data-input-kind="${kind}"]`).innerText();
    await page.evaluate(()=>{window.closeFixture.refreshInputStatus=false;window.inputStaleFrom=Date.now();});
    await page.waitForFunction(()=>Date.now()-window.inputStaleFrom>=1200);
    await page.screenshot({path:"input-status-gap-1200ms.png"});
    check(await page.evaluate(()=>document.querySelector('[data-input-kind="microphone"]').dataset.inputState==="connected"&&document.querySelector('[data-input-kind="system"]').dataset.inputState==="connected"),"a status update gap of about 1.2 s showed stale");
    check((await label("microphone")).includes("接続済み")&&(await label("system")).includes("接続済み")&&!(await inputs.allInnerTexts()).join("").includes("状態の更新を確認できません"),"a short gap changed the connection label");
    results.push("a status update gap of about 1.2 s keeps showing the last connected state");
    await page.waitForFunction(()=>Date.now()-window.inputStaleFrom>=5500);
    await page.screenshot({path:"input-status-gap-5500ms.png"});
    await states("stale","stale");
    check((await label("microphone")).includes("状態の更新を確認できません")&&(await label("system")).includes("状態の更新を確認できません"),"a gap of more than 5 s did not show the stale label");
    results.push("a status update gap of more than 5 s expires both live statuses");
    await page.goto("http://127.0.0.1:1420/?window=recorder");await page.waitForFunction(()=>!!window.closeFixture);await page.setViewportSize({width:227,height:101});
    await page.evaluate(()=>{window.closeFixture.refreshInputStatus=true;return window.closeFixture.recordChanged({phase:"recording",sessionId:crypto.randomUUID(),meetingId:crypto.randomUUID()});});
    await set(binding("disconnected",1,1,"device_disconnected"),binding("disconnected",1,1,"stream_stopped"));await states("disconnected","disconnected");
    check(await page.locator(".mini-shell").evaluate(e=>e.scrollHeight<=e.clientHeight+1&&e.scrollWidth<=e.clientWidth+1),"mini input status overflow");
    check(await page.evaluate(()=>window.closeFixture.calls.every(c=>!["receive_recording_input_notice","render_recording_input_notice","close_recording_input_notice"].includes(c.command))),"mini consumed unseen notifications");
    results.push("mini reports both inputs without overflow or notification acknowledgement");
    return {passed:results.length,results};
  }catch(cause){throw Error(`after ${results.length} cases: ${cause}; body=${await page.locator("body").innerText()}`, { cause });}finally{await page.context().unrouteAll();}
}
