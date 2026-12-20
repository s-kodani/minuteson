// Current speaker filters/name modals with synthetic persistence only.
async(page,capturePath)=>{
  const results=[],check=(v,m)=>{if(!v)throw Error(m);};
  await page.evaluate(()=>window.monBrowserFixture.setUtterances(Array.from({length:70},(_,i)=>({id:`speech-${i}`,trackId:'microphone',startUs:i*1_000_000,endUs:(i+1)*1_000_000,recognizedText:`本文${i}`,effectiveText:`本文${i}`,attributionState:i%3===2?'unknown':'assigned',speakerIds:i%3===2?[]:[i%3===0?'speaker-a':'speaker-b']}))));
  await page.getByRole('button',{name:'会議A',exact:true}).click();
  const editor=page.getByRole('region',{name:'文字起こし編集',exact:true});
  const body=editor.getByRole('region',{name:'発言本文',exact:true});
  await body.waitFor();
  const virtual=await page.evaluate(()=>window.monTranscriptVirtualizeThreshold===0);
  const utteranceCount=async()=>virtual ? Number(await body.getByRole('listitem').first().getAttribute('aria-setsize')) : body.getByRole('article').count();
  check(await utteranceCount()===70,'utterance list still truncates matching rows');
  const count=()=>page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==='save_transcript_draft').length);
  await editor.getByRole('button',{name:'田中の発言で絞り込み',exact:true}).click();
  check(await utteranceCount()===24,'speaker filter includes wrong rows');
  await page.getByRole('searchbox',{name:'発言を検索',exact:true}).fill('本文0');check(await utteranceCount()===1,'speaker/text filters do not intersect');
  const unknown=editor.getByRole('button',{name:'話者不明の発言 23',exact:true});check(await unknown.isVisible(),'unknown speaker count is missing or affected by search');
  await page.getByRole('searchbox',{name:'発言を検索',exact:true}).fill('');await unknown.click();check(await utteranceCount()===23,'unknown filter invents an assigned speaker');
  await editor.getByRole('button',{name:/^すべての発言/}).click();check(await utteranceCount()===70,'clearing filters loses utterances');check(await editor.locator('.transcript-pages').count()===0,'utterance pagination remains');
  if(virtual){
    await body.evaluate(list=>{list.scrollTop=list.scrollHeight;});
    await body.locator('[data-utterance-id="speech-69"]').waitFor();
  }
  check(await body.locator('[data-utterance-id]').last().getAttribute('data-utterance-id')==='speech-69','final utterance is not in sequence');
  results.push('speaker unknown and text filters combine correctly and all 70 rows remain available without pagination');
  await editor.getByRole('button',{name:'田中を編集',exact:true}).click();
  const name=page.getByRole('dialog',{name:'話者の編集',exact:true}),input=name.getByRole('textbox',{name:'表示名',exact:true});await input.waitFor();
  await input.fill('未確定の話者名');check(await count()===0,'typing a name automatically saves');await page.keyboard.press('Escape');await name.waitFor({state:'hidden'});check(await editor.getByRole('button',{name:'田中を編集',exact:true}).count()===1,'cancelling changed the label');
  await editor.getByRole('button',{name:'田中を編集',exact:true}).click();await input.fill('確認済みの名前');await name.getByRole('button',{name:'保存',exact:true}).click();await name.waitFor({state:'hidden'});check(await count()===1&&await editor.getByRole('button',{name:'確認済みの名前を編集',exact:true}).count()===1,'explicit name save was lost or duplicated');
  results.push('name labels open a plain modal; typing/cancel does not save; one explicit save updates the same speaker');
  await editor.getByRole('button',{name:'確認済みの名前を編集',exact:true}).click();await input.fill('失敗しても保持する名前');await page.evaluate(()=>window.monBrowserFixture.failSave=true);await name.getByRole('button',{name:'保存',exact:true}).click();await name.getByRole('button',{name:'保存を再試行',exact:true}).waitFor();check(await input.inputValue()==='失敗しても保持する名前','failed save discarded input');await page.evaluate(()=>window.monBrowserFixture.failSave=false);await name.getByRole('button',{name:'保存を再試行',exact:true}).click();await name.waitFor({state:'hidden'});
  results.push('failed name saving retains input and explicit retry resolves the same edit');
  for(const [width,theme]of [[1280,'light'],[900,'dark'],[760,'light'],[360,'dark']]){
    await page.setViewportSize({width,height:800});await page.evaluate(t=>document.documentElement.dataset.theme=t,theme);
    await page.waitForFunction(()=>document.querySelector('.workspace-panel-shell')?.dataset.narrow===String(matchMedia('(max-width: 760px)').matches));
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
    const drawer=page.getByRole('dialog',{name:'話者一覧',exact:true});
    if(width<=760){if(!await drawer.isVisible())await page.getByRole('button',{name:'話者一覧を開く',exact:true}).click();await drawer.waitFor();check(await drawer.getByRole('button',{name:'失敗しても保持する名前を編集',exact:true}).isVisible(),'narrow drawer lost speaker controls');}
    const panel=width<=760?drawer:page.getByRole('complementary',{name:'話者一覧',exact:true});
    check(await panel.getByRole('heading').count()===0,'speaker list shows a heading again');
    const [merge,add]=[await panel.getByRole('button',{name:'話者を統合',exact:true}).boundingBox(),await panel.getByRole('button',{name:'話者を追加',exact:true}).boundingBox()];
    const all=await panel.getByRole('button',{name:/^すべての発言/}).boundingBox();
    check(Math.abs(merge.y-add.y)<=1&&merge.x+merge.width<=add.x,'add speaker is not on the right of merge');
    check(Math.abs(merge.x-all.x)<=1&&Math.abs(add.x+add.width-all.x-all.width)<=1,'merge and add speaker are not at both ends of the list');
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'speaker layout overflows horizontally');await page.screenshot({path:capturePath(`speakers-${width}-${theme}.png`)});
    if(width<=760){await drawer.getByRole('button',{name:'話者一覧を閉じる',exact:true}).click();await drawer.waitFor({state:'hidden'});}
  }
  results.push('wide speaker panel and narrow modal drawer keep merge and add speaker at both ends, without a heading or horizontal overflow');
  // 話者一覧を最小の幅にしたときは、ボタンを縮めずに追加だけを次の行の右端へ下げる。
  await page.setViewportSize({width:1280,height:800});
  await page.waitForFunction(()=>document.querySelector('.workspace-panel-shell')?.dataset.narrow==='false');
  const divider=page.getByRole('separator',{name:'話者一覧の幅',exact:true}),side=page.getByRole('complementary',{name:'話者一覧',exact:true});
  await divider.press('Home');
  const [merge,add,all]=[await side.getByRole('button',{name:'話者を統合',exact:true}).boundingBox(),await side.getByRole('button',{name:'話者を追加',exact:true}).boundingBox(),await side.getByRole('button',{name:/^すべての発言/}).boundingBox()];
  check(merge.height===add.height&&add.y>=merge.y+merge.height&&Math.abs(add.x+add.width-all.x-all.width)<=1,'narrow speaker list squeezes merge or misplaces add speaker');
  await divider.dblclick();
  results.push('the minimum-width speaker list keeps button sizes and wraps add speaker to the right end');
  // 名前がある話者が既定の名前と同じ文字を入れたときは、その文字を名前として保存する。
  await editor.getByRole('button',{name:'失敗しても保持する名前を編集',exact:true}).click();await input.fill('話者A');
  const [field,button]=[await input.boundingBox(),await name.getByRole('button',{name:'保存',exact:true}).boundingBox()];
  check(Math.abs(field.y-button.y)<=1&&field.x+field.width<=button.x,'save is not on the right of the name field');
  await name.getByRole('button',{name:'保存',exact:true}).click();await name.waitFor({state:'hidden'});
  check(await page.evaluate(()=>window.monBrowserFixture.draft.payload.speaker_names.find(n=>n.speaker_id==='speaker-a')?.display_name)==='話者A','a named speaker could not take the default text as a name');
  results.push('a named speaker saves the default text literally, with save beside the field');
  check(await page.getByRole('button',{name:/一括割り当て|編集を開始/}).count()===0,'retired bulk tools remain');
  results.push('speaker controls retain individual editing and restored merge without bulk assignment');
  return {passed:results.length,results};
}
