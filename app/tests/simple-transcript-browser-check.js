async (page, capturePath = path => path) => {
  const results=[], check=(value,message)=>{if(!value)throw Error(message);};
  await page.getByRole("button",{name:"会議A",exact:true}).click();
  await page.getByRole("heading",{name:"発言一覧",exact:true}).waitFor();
  check(await page.getByRole("button",{name:/編集オプション|内容を確認|候補を採用|直前版|エンジン設定/}).count()===0,"obsolete editing/model/candidate actions remain");
  check(await page.locator(".transcript-workspace-tools,.speaker-merge-tools").count()===0,"removed options are only hidden");
  results.push("meeting has no candidate, per-meeting model or edit-options screens");
  const search = page.getByRole("searchbox", { name: "発言を検索" });
  for (const width of [1360, 400]) {
    await page.setViewportSize({ width, height: 900 });
    check(await page.locator(".transcript-main").evaluate(main => {
      // 検索欄は見出しの行にあるので、発言の一覧は本文の領域の先頭から始まる。
      const contentTop = main.getBoundingClientRect().top + parseFloat(getComputedStyle(main).paddingTop);
      const list = main.querySelector(".utterance-list").getBoundingClientRect();
      const row = main.querySelector(".utterance-row");
      const { top, bottom } = row.getBoundingClientRect();
      const meta = row.querySelector(".utterance-meta").getBoundingClientRect();
      const body = row.querySelector(".utterance-text").getBoundingClientRect();
      return Math.abs(list.top - contentTop) <= 1 &&
        Math.abs(body.top - meta.bottom - 8) <= 1 &&
        Math.abs(meta.top - top - (bottom - body.bottom)) <= 1;
    }), `search and utterance spacing is inconsistent at ${width}px`);
    await page.screenshot({ path: capturePath(`utterance-spacing-${width}.png`) });
    await search.fill("一致しない検索語");
    const empty = page.getByText("条件に一致する発言はありません。", { exact: true });
    await empty.waitFor();
    check(await empty.evaluate(message => {
      const main = message.parentElement, style = getComputedStyle(main), bounds = main.getBoundingClientRect();
      const notice = message.getBoundingClientRect();
      return Math.abs(notice.top - bounds.top - parseFloat(style.paddingTop)) <= 1 && Math.abs(notice.left - bounds.left - parseFloat(style.paddingLeft)) <= 1;
    }), `empty search message is not at the top of the transcript at ${width}px`);
    await page.screenshot({ path: capturePath(`utterance-no-search-results-${width}.png`) });
    await search.fill("");
  }
  await page.setViewportSize({ width: 1360, height: 900 });
  results.push("utterance spacing and the empty search state match at desktop and compact widths");
  const body=()=>page.getByRole("button",{name:"00:00:00の発言を編集",exact:true});
  const editor=()=>page.getByRole("textbox",{name:"00:00:00の発言",exact:true});
  const save=()=>page.locator(".utterance-text-edit").getByRole("button",{name:"保存",exact:true});
  await body().click(); await editor().fill("個別に修正した本文"); await save().click(); await editor().waitFor({state:"hidden"});
  check(await page.evaluate(()=>window.monBrowserFixture.draft.payload.utterances[0].effective_text==="個別に修正した本文"),"text not saved");
  await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="00:00:00の発言を編集");
  check(await body().evaluate(e=>e===document.activeElement),"saved utterance lost keyboard focus");
  await page.keyboard.press("Enter"); await editor().fill("キャンセルする本文"); await page.keyboard.press("Escape"); await editor().waitFor({state:"hidden"});
  await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="00:00:00の発言を編集");
  check(await body().evaluate(e=>e===document.activeElement) && await body().innerText()==="個別に修正した本文","Escape lost focus or changed saved text");
  results.push("one utterance edits and saves without opening an options screen");
  // 検索語に当たった語の強調。
  const row=page.locator('[data-utterance-id="speech-a"]');
  const marks=()=>row.locator("mark").allTextContents();
  const allMarks=page.locator(".utterance-list mark");
  const sentence="点検日の点検は Pump と PUMP";
  await body().click(); await editor().fill(sentence); await save().click(); await editor().waitFor({state:"hidden"});
  check(await allMarks.count()===0,"text is highlighted without a search");
  await search.fill("点検");
  check(JSON.stringify(await marks())==='["点検","点検"]',"not every occurrence is highlighted");
  await search.fill("  pUmP ");
  check(JSON.stringify(await marks())==='["Pump","PUMP"]',"highlight does not ignore case and surrounding spaces");
  check(await body().innerText()===sentence,"highlight changed the displayed text");
  check(await row.locator(".utterance-meta mark").count()===0,"speaker name or time is highlighted");
  await search.fill("田中"); check(await allMarks.count()===0,"speaker name is searched");
  await search.fill("点検");
  for (const colorScheme of ["light","dark"]) {
    await page.emulateMedia({colorScheme});
    await page.waitForFunction(theme=>document.documentElement.dataset.theme===theme,colorScheme);
    const style=await row.locator("mark").first().evaluate(mark=>{
      const {color,backgroundColor,paddingLeft,paddingRight}=getComputedStyle(mark);
      const luminance=value=>value.match(/[\d.]+/g).slice(0,3).map(channel=>channel/255)
        .map(c=>c<=0.04045?c/12.92:((c+0.055)/1.055)**2.4).reduce((sum,c,i)=>sum+c*[0.2126,0.7152,0.0722][i],0);
      const [high,low]=[luminance(color),luminance(backgroundColor)].sort((a,b)=>b-a);
      return {backgroundColor,color,ratio:(high+0.05)/(low+0.05),padding:paddingLeft+paddingRight};
    });
    check(style.backgroundColor===(colorScheme==="light"?"rgb(253, 230, 138)":"rgb(133, 77, 14)"),`unexpected ${colorScheme} highlight ${style.backgroundColor}`);
    check(style.ratio>=4.5,`${colorScheme} highlight contrast is ${style.ratio}`);
    check(style.padding==="0px0px","highlight padding moves the text");
  }
  await page.emulateMedia({colorScheme:null});
  // 選択範囲は本文のまま。本文を選択している間のクリックでは、編集を開かない。
  check(await body().evaluate(element=>{
    const selection=getSelection(); selection.selectAllChildren(element);
    const text=selection.toString();
    element.dispatchEvent(new MouseEvent("click",{bubbles:true,detail:1}));
    selection.removeAllRanges();
    return text;
  })===sentence && await editor().count()===0,"highlight broke selection or opened the editor during selection");
  await row.locator("mark").first().click(); await editor().waitFor();
  check(await row.locator("mark").count()===0 && await editor().inputValue()===sentence,"editor keeps highlight or changed the text");
  await page.keyboard.press("Escape"); await editor().waitFor({state:"hidden"});
  check(JSON.stringify(await marks())==='["点検","点検"]',"highlight did not return after cancel");
  await body().focus(); await page.keyboard.press("Enter"); await editor().fill("点検を終えた"); await save().click(); await editor().waitFor({state:"hidden"});
  check(JSON.stringify(await marks())==='["点検"]',"highlight did not return after save");
  await search.fill(""); check(await allMarks.count()===0,"highlight remains after clearing the search");
  results.push("search hits are highlighted outside the editor without changing editing, selection or names");
  await page.getByRole("button",{name:"田中を編集",exact:true}).click();
  const name=page.getByRole("dialog",{name:"話者の編集",exact:true});
  await name.getByRole("textbox").fill("山田"); await name.getByRole("button",{name:"保存",exact:true}).click();await name.waitFor({state:"hidden"});
  check(await page.getByRole("button",{name:"山田を編集",exact:true}).count()===1,"speaker name not reflected");
  results.push("speaker label opens a small rename modal and saves");
  await page.getByRole("button",{name:"00:00:00の話者を変更",exact:true}).click();
  const assignment=page.getByRole("dialog",{name:"00:00:00の話者を変更",exact:true});
  const assignmentWrites=await page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==="save_transcript_draft").length);
  await assignment.getByRole("checkbox",{name:"佐藤",exact:true}).check();
  check(await assignment.isVisible() && await page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==="save_transcript_draft").length)===assignmentWrites,"checkbox saved or closed assignment");
  await assignment.getByRole("button",{name:"保存",exact:true}).click();
  await page.waitForFunction(()=>window.monBrowserFixture.draft.payload.utterances.find(u=>u.utterance_id==="speech-a").speaker_ids.includes("speaker-b"));
  await assignment.waitFor({state:"hidden"});
  results.push("individual speaker assignment saves without bulk selection");
  await body().click();await editor().fill("保存失敗でも保持する本文");
  await page.evaluate(()=>{window.monBrowserFixture.failSave=true;});await save().click();
  const retrySave = page.getByRole("button",{name:"保存を再試行",exact:true});
  await retrySave.waitFor();
  check(await retrySave.evaluate(button => {
    const heading = document.querySelector(".transcript-primary-heading h2").getBoundingClientRect();
    const previous = button.closest(".transcript-feedback").previousElementSibling.getBoundingClientRect();
    const bounds = button.getBoundingClientRect();
    return Math.abs(bounds.left - heading.left) <= 1 && bounds.top - previous.bottom >= 8 && bounds.width < 200;
  }), "retry button is flush with the edge or stretches across the tab");
  await page.screenshot({ path: capturePath("utterance-save-retry.png") });
  const failures=await page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==="save_transcript_draft").length);
  await page.getByRole("button",{name:"設定",exact:true}).click();
  check(await editor().inputValue()==="保存失敗でも保持する本文","navigation lost failed input");
  check(await page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==="save_transcript_draft").length)===failures,"navigation replayed failed write");
  await page.evaluate(()=>{window.monBrowserFixture.failSave=false;});
  await page.getByRole("button",{name:"保存を再試行",exact:true}).click();await editor().waitFor({state:"hidden"});
  results.push("save failure retains input and blocks leaving/replay until explicit retry");
  await body().click();await editor().fill("応答喪失の保存結果");
  await page.evaluate(()=>{window.monBrowserFixture.lostTranscriptSaveResponse=true;}); await save().click();
  await page.getByRole("button",{name:"保存を再試行",exact:true}).waitFor();
  const lost=await page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==="save_transcript_draft").length);
  await page.getByRole("button",{name:"保存を再試行",exact:true}).click();await editor().waitFor({state:"hidden"});
  check(await page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==="save_transcript_draft").length)===lost,"readback resent a successful write");
  results.push("lost save acknowledgement is proven by readback without a duplicate write");
  await body().click();await editor().fill("移動する前に保存");await page.getByRole("button",{name:"設定",exact:true}).click();
  await page.getByRole("heading",{name:"設定",exact:true}).waitFor();
  check(await page.evaluate(()=>window.monBrowserFixture.draft.payload.utterances.find(u=>u.utterance_id==="speech-a").effective_text==="移動する前に保存"),"leaving omitted pending text");
  await page.getByRole("button",{name:"前の画面へ戻る",exact:true}).click();await page.getByRole("heading",{name:"発言一覧",exact:true}).waitFor();
  check((await body().innerText())==="移動する前に保存","return lost persisted text");
  results.push("leaving and returning saves and reloads individual human editing");
  await page.screenshot({path:"simple-transcript.png"});
  return {passed:results.length,results};
}
