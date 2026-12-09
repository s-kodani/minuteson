// Production UI with synthetic IPC. No capture device or real meeting access.
// Recording and import never ask for a speaker count; separation asks for it later.
async (page, _capturePath, detailUI) => {
  const results=[], check=(value,message)=>{if(!value)throw Error(message);};
  const out="output/playwright/initial-speaker-count";
  const imported=()=>page.locator("dialog[open]").filter({has:page.getByRole("heading",{name:"音声を取り込む",exact:true})});
  const speakers=root=>root.getByRole("group",{name:"会議全体の話者数",exact:true});
  await page.goto("http://127.0.0.1:1420/tests/import-browser.html");
  await page.getByRole("button",{name:"音声を取り込む",exact:true}).click();
  await page.waitForFunction(()=>window.monImportFixture?.import.phase==="ready");
  check(await speakers(imported()).count()===0,"import still asks for a speaker count");
  await page.setViewportSize({width:360,height:800});
  check(!await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),"import overflows at 360");
  await page.screenshot({path:`${out}/import-360.png`});
  await imported().getByRole("button",{name:"取り込む",exact:true}).click();
  await page.waitForFunction(()=>window.monImportFixture.calls.some(c=>c.command==="start_audio_import"));
  const request=await page.evaluate(()=>window.monImportFixture.calls.find(c=>c.command==="start_audio_import").args.request);
  check(Object.keys(request).join()==="token,title","import request carries analysis options");
  results.push("import confirms and sends only the source and title");

  await page.setViewportSize({width:1200,height:900});
  await detailUI.routeFixture(page.context(), "application-close-browser-fixture.js");
  const workspace=()=>page.getByRole("region",{name:"録音状態",exact:true});
  await page.goto("http://127.0.0.1:1420/");
  await page.getByRole("button",{name:"新しい録音",exact:true}).click();
  await page.waitForFunction(()=>!document.querySelector("#recording-title")?.disabled);
  const confirmation=()=>page.getByRole("dialog",{name:"選択した会議の録音を開始しますか？",exact:true});
  check(await speakers(workspace()).count()===0,"speaker selection remains in preparation");
  await workspace().getByRole("button",{name:"録音を開始",exact:true}).click();
  await confirmation().waitFor();
  check(await speakers(confirmation()).count()===0,"recording confirmation still asks for a speaker count");
  for(const width of [1280,360]) {
    await page.setViewportSize({width,height:900});
    check(!await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),`overflow at ${width}`);
    await page.screenshot({path:`${out}/recording-${width}.png`});
  }
  await confirmation().getByRole("button",{name:"録音を開始する",exact:true}).click();
  await confirmation().waitFor({state:"hidden"});
  const calls=await page.evaluate(()=>window.closeFixture.calls.filter(c=>c.command==="start_recording"));
  check(calls.length===1&&!("numSpeakers" in calls[0].args),"recording request carries a speaker count or was replayed");
  results.push("recording starts once without a speaker count and fits narrow screens");
  return {passed:results.length,results};
}
