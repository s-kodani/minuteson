// Product recording UI, synthetic command boundary; no native capture or files.
async (page, _capturePath, detailUI) => {
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  await detailUI.routeFixture(page.context(), "application-close-browser-fixture.js");
  const workspace=()=>page.getByRole("region",{name:"録音状態",exact:true});
  const message="音声を保存できていない可能性があります。保存先の空き容量と接続を確認してください。";
  const alert=()=>workspace().locator(".recording-write-warning");
  const notified=()=>page.evaluate(()=>window.closeFixture.notificationHistory().some(n=>/保存できていない|書込み/u.test(n.message)));
  const count=()=>page.evaluate(()=>window.closeFixture.calls.filter(c=>c.command==="get_recording_writes").length);
  // Each track is a state without evidence, or the age of its newest write.
  const set=async(a,b)=>page.evaluate(([a,b])=>{const f=window.closeFixture,t=x=>typeof x==="string"?{state:x,frames:null,ageMs:null}:{state:"written",frames:64000,ageMs:x};f.writes={schemaVersion:1,ownerId:f.recording.sessionId,revision:1,microphone:t(a),system:t(b)};},[a,b]);
  const raised=async()=>{await page.clock.runFor(20000);await alert().waitFor();};
  const cleared=async()=>{await page.clock.runFor(3500);await alert().waitFor({state:"detached"});};
  const quiet=async message=>{await page.clock.runFor(20000);check(await alert().count()===0,message);};
  try{
    await page.goto("http://127.0.0.1:1420/");await page.waitForFunction(()=>!!window.closeFixture);await page.getByRole("button",{name:"新しい録音",exact:true}).click();
    await page.locator("#recording-title").waitFor();check(await count()===0,"preparation requested write evidence");
    await page.getByRole("button",{name:"録音を開始",exact:true}).click();const dialog=page.getByRole("dialog",{name:"選択した会議の録音を開始しますか？",exact:true});await dialog.getByRole("button",{name:"録音を開始する",exact:true}).click();await dialog.waitFor({state:"hidden"});
    await quiet("a recording that is still preparing reported a save problem");check(await count()===0,"preparing requested write evidence");
    results.push("nothing is read or reported before the recording starts");

    await set(1200,1200);await page.evaluate(()=>window.closeFixture.recordChanged({phase:"recording",microphoneConnected:true,systemAudioConnected:true}));
    await workspace().getByRole("heading",{name:"入力と保存の状態",exact:true}).waitFor();
    check((await workspace().locator(".recording-input-table thead th").allInnerTexts()).join("/")==="入力/接続/入力レベル","input table columns changed");
    const text=await workspace().innerText();
    for(const removed of ["書込み","この端末に保存中","録音後の解析","録音終了後に実行"])check(!text.includes(removed),`recording screen still shows ${removed}`);
    await quiet("healthy writes reported a save problem");const reads=await count();check(reads>3&&reads<12,`writes were read ${reads} times in 20 seconds`);
    results.push("healthy recording shows neither write state nor the analysis row, and no warning");

    await page.evaluate(()=>window.closeFixture.failWrites=true);await page.clock.runFor(10000);check(await alert().count()===0,"a short gap was reported");
    await raised();check(await alert().innerText()===message&&!await notified(),"the warning text changed or a notification was raised");results.push("writes that stay unconfirmed show one line under the input table, without a notification");
    await page.evaluate(()=>window.closeFixture.failWrites=false);await cleared();results.push("the warning closes once a write is confirmed again");

    for(const [a,b] of [["unavailable","unavailable"],["waiting","waiting"],[20000,20000]]){
      await set(a,b);await raised();await set(1200,1200);await cleared();
    }
    results.push("unverifiable, never written and stale audio are each reported");
    await set("unavailable",1200);await quiet("one saving input was reported as a save problem");results.push("one input still being saved is not reported");

    await page.evaluate(()=>window.closeFixture.holdWrites=true);await page.clock.runFor(3500);
    const held=await count();await raised();check(await count()===held,"a hung read overlapped another read");
    await set(1200,1200);await page.evaluate(()=>{const f=window.closeFixture;f.holdWrites=false;f.pendingWrites.splice(0).forEach(resolve=>resolve());});await cleared();
    results.push("a hung read is reported without overlapping another read");

    await set("unavailable","unavailable");
    await page.evaluate(()=>{Object.defineProperty(document,"visibilityState",{configurable:true,get:()=>"hidden"});document.dispatchEvent(new Event("visibilitychange"));});
    const hidden=await count();await page.clock.runFor(60000);check(await count()===hidden&&await alert().count()===0,"a hidden window kept reading or counted hidden time");
    await page.evaluate(()=>{delete document.visibilityState;document.dispatchEvent(new Event("visibilitychange"));});
    await page.clock.runFor(9000);check(await alert().count()===0,"hidden time counted toward the warning");await raised();
    results.push("hidden windows do not read, and the hidden time is not counted");

    await page.evaluate(()=>window.closeFixture.recordChanged({phase:"stopping"}));await cleared();const stopped=await count();
    await page.clock.runFor(8000);check(await count()===stopped,"stop retained write reads");results.push("stopping removes the warning and ends the reads");

    await page.evaluate(()=>window.closeFixture.recordChanged({phase:"recording"}));await raised();
    for(const [width,theme] of [[1280,"light"],[960,"dark"],[360,"dark"]]){
      await page.setViewportSize({width,height:900});await page.evaluate(theme=>document.documentElement.dataset.theme=theme,theme);
      await workspace().locator(".recording-input-table").scrollIntoViewIfNeeded();
      check(await workspace().evaluate(e=>e.scrollWidth<=e.clientWidth+1&&document.documentElement.scrollWidth<=innerWidth+1),`recording screen overflow ${width}`);
      await alert().waitFor();await page.screenshot({path:`recording-writes-${width}-${theme}.png`,fullPage:true});results.push(`recording screen fits ${width}px ${theme}`);
    }
    return {passed:results.length,results};
  }catch(cause){throw Error(`after ${results.length} cases: ${cause}; body=${await page.locator("body").innerText()}`, { cause });}finally{await page.context().unrouteAll();}
}
