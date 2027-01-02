// Production main window with synthetic recovery and closed-input events.
async (page, _capturePath, detailUI) => {
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  await detailUI.routeFixture(page.context(), "application-close-browser-fixture.js");
  try{
    await page.goto("http://127.0.0.1:1420/");await page.waitForFunction(()=>!!window.closeFixture);
    await page.getByRole("navigation",{name:"メインナビゲーション",exact:true}).waitFor();
    await page.evaluate(()=>{const f=window.closeFixture;window.dataFixture.meetings.push({id:"63500000-0000-4000-8000-000000000001",title:"通知を出さない会議",lifecycle:"recorded",createdAt:Date.now(),updatedAt:Date.now(),lockVersion:0});return f.recordChanged({phase:"idle"});});
    await page.clock.runFor(1600);
    check(await page.evaluate(()=>window.closeFixture.notificationHistory().length===0),"closed input events created notifications");
    check(await page.evaluate(()=>window.closeFixture.calls.every(c=>!c.command.includes("archived_recording_input"))),"retired input notification delivery still runs");
    results.push("closed microphone and PC interruption/recovery events neither notify nor run delivery IO");
    const before=await page.evaluate(()=>window.closeFixture.calls.filter(c=>c.command==="list_meetings").length);
    await page.evaluate(()=>window.emitResidencyFixture("recordings-recovered",["63500000-0000-4000-8000-000000000001"]));
    await page.waitForFunction(n=>window.closeFixture.calls.filter(c=>c.command==="list_meetings").length>n,before);
    check(await page.evaluate(()=>window.closeFixture.notificationHistory().length===0),"successful recovery created a notification");
    results.push("successful recovery refreshes meetings silently");
    await page.evaluate(()=>window.closeFixture.showQueueBlockers());
    await page.getByRole("button",{name:"通知一覧",exact:true}).click();
    const dialog=page.getByRole("dialog",{name:"通知一覧",exact:true});await dialog.waitFor();
    await dialog.locator(".toast-card").filter({hasText:"合成優先通知 block1"}).waitFor();
    check(!(await dialog.innerText()).match(/取得が中断|取得が復帰|前回の音声保存/u),"removed input/recovery notification appeared in the list");
    results.push("other error notifications remain available in the notification list");
    return {passed:results.length,results};
  }finally{await page.context().unrouteAll();}
}
