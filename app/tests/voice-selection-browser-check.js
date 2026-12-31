async(page,capturePath)=>{
  const results=[],check=(v,m)=>{if(!v)throw Error(m);};
  await page.getByRole('button',{name:'会議A',exact:true}).click();
  await page.getByRole('region',{name:'発言本文',exact:true}).waitFor();
  await page.evaluate(()=>{
    // speaker-b has no original matching window. It models a corrected/manual
    // assignment and must nevertheless allow explicit enrollment.
    window.monVoiceFixture.candidates=Array.from({length:23},(_,i)=>({speakerId:'speaker-b',trackId:'microphone',startUs:i*30e6,endUs:i*30e6+(i<2?15e6:2e6),utteranceId:`manual-${i}`,text:`修正した話者の発言 ${i+1}`}));
  });
  const row=name=>page.getByRole('button',{name:`${name}を編集`,exact:true});
  const speakerDialog=page.getByRole('dialog',{name:'話者の編集',exact:true});
  const register=speakerDialog.getByRole('button',{name:'声を登録',exact:true});
  const enabled=()=>page.waitForFunction(()=>[...document.querySelectorAll('.speaker-voice button')].find(b=>b.textContent==='声を登録')?.disabled===false);
  const close=async()=>{await page.keyboard.press('Escape');await speakerDialog.waitFor({state:'hidden'});};
  await row('田中').click();
  await speakerDialog.getByText('登録できる1秒以上の単独音声がありません。',{exact:true}).waitFor();
  check(await register.isDisabled(),'speaker without candidates can register');await close();
  await row('佐藤').click();await enabled();
  await register.click();
  const dialog=page.getByRole('dialog',{name:'声を人物として登録',exact:true});await dialog.waitFor();
  const boxes=dialog.getByRole('checkbox');
  check(await boxes.count()===20,'candidate page is not limited to 20');
  check(await boxes.nth(0).isChecked()&&await boxes.nth(1).isChecked(),'two longest candidates not initially selected');
  check(await boxes.nth(2).isDisabled(),'third candidate can be selected at maximum');
  await boxes.nth(0).uncheck();await boxes.nth(1).uncheck();
  check(await dialog.getByRole('button',{name:'声を登録',exact:true}).isDisabled(),'zero selections allow enrollment');
  await boxes.nth(2).focus();await page.keyboard.press('Space');
  check(await boxes.nth(2).isChecked(),'keyboard selection failed');
  await dialog.getByRole('button',{name:'次の20件',exact:true}).click();
  check(await boxes.count()===3,'last candidate page missing');
  await boxes.nth(0).check();
  await dialog.getByRole('button',{name:'候補21の登録区間を再生して確認',exact:true}).click();
  await page.waitForFunction(()=>window.monBrowserFixture.calls.some(c=>c.command==='prepare_markdown_interval_playback'));
  check(await page.evaluate(()=>{const r=window.monBrowserFixture.calls.filter(c=>c.command==='prepare_markdown_interval_playback').at(-1)?.args.request;return r.startUs===600e6&&r.endUs===602e6&&r.mode==='mixed';}),'preview differs from selected interval');
  await dialog.getByRole('textbox',{name:'人物名',exact:true}).fill('シオツキ');
  await page.evaluate(()=>{window.monVoiceFixture.loseResponse=true;});
  await dialog.getByRole('button',{name:'声を登録',exact:true}).click();
  await dialog.getByRole('button',{name:'登録できたか確認',exact:true}).waitFor();
  check(await boxes.nth(0).isDisabled(),'uncertain submission permits changes');
  await dialog.getByRole('button',{name:'登録できたか確認',exact:true}).click();await dialog.waitFor({state:'hidden'});
  check(await page.evaluate(()=>{const r=window.monVoiceFixture.requests;return r.length===1&&r[0].speakerId==='speaker-b'&&r[0].selectedWindows.length===2&&r[0].selectedWindows[0].startUs===60e6&&r[0].selectedWindows[1].startUs===600e6;}),'submitted selection changed or duplicate job created');
  results.push('manual assignment candidates support pagination, keyboard selection, exact preview and immutable lost-reply retry');
  await page.evaluate(()=>window.monVoiceFixture.complete());
  await enabled();
  await register.click();await dialog.waitFor();
  // A definitive rejection reloads changed candidates and requires review.
  await page.evaluate(()=>{window.monVoiceFixture.candidates=window.monVoiceFixture.candidates.slice(1);window.monVoiceFixture.contextRevision++;window.monVoiceFixture.failStart=true;});
  await dialog.getByRole('button',{name:'声を登録',exact:true}).click();
  await dialog.getByText('登録候補が変更されました。区間を選び直すか、残った選択を確認してください。',{exact:true}).waitFor();
  check(await dialog.getByRole('button',{name:'声を登録',exact:true}).isDisabled(),'stale selection permits enrollment');
  await dialog.getByRole('button',{name:'選択区間を確認しました',exact:true}).click();
  await page.evaluate(()=>{window.monVoiceFixture.failStart=false;});
  check(await dialog.getByRole('button',{name:'声を登録',exact:true}).isEnabled(),'review did not restore valid selection');
  results.push('removed candidate blocks enrollment until the remaining selection is explicitly reviewed');
  await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});
  await page.evaluate(()=>window.monVoiceFixture.candidates.push({speakerId:'speaker-a',trackId:'microphone',startUs:0,endUs:15e6,utteranceId:'saved-correction',text:'保存後の候補'}));
  await close();
  await row('田中').click();
  await speakerDialog.getByRole('textbox',{name:'表示名',exact:true}).fill('確認用の田中');
  const reads=()=>page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==='get_voice_context').length);
  await page.clock.runFor(1000);const before=await reads();
  await speakerDialog.getByRole('button',{name:'保存',exact:true}).click();await speakerDialog.waitFor({state:'hidden'});
  await page.waitForFunction(count=>window.monBrowserFixture.calls.filter(c=>c.command==='get_voice_context').length>count,before);
  await row('確認用の田中').click();await enabled();await close();
  results.push('saving transcript edits rereads candidates for the next speaker modal');
  // 本文だけの保存では、声の情報も処理の一覧も読み直さない。編集後の本文は、話者の編集を開くときに読み直して出す。
  const commandCount=command=>page.evaluate(command=>window.monBrowserFixture.calls.filter(c=>c.command===command).length,command);
  await page.clock.runFor(1000);const beforeText=[await reads(),await commandCount('get_analysis_jobs'),await commandCount('save_transcript_draft')];
  await page.getByRole('button',{name:'00:00:00の発言を編集',exact:true}).click();
  const body=page.getByRole('textbox',{name:'00:00:00の発言',exact:true});
  await body.fill('編集後の本文です。');await body.press('Control+Enter');await body.waitFor({state:'hidden'});
  await page.evaluate(()=>{window.monVoiceFixture.candidates.find(c=>c.speakerId==='speaker-a').text='編集後の本文です。';window.monVoiceFixture.contextRevision++;});
  await page.clock.runFor(1000);
  check(await commandCount('save_transcript_draft')===beforeText[2]+1,'the text edit was not saved');
  check(await reads()===beforeText[0],`a text-only save reread the voice context ${await reads()-beforeText[0]} time(s)`);
  check(await commandCount('get_analysis_jobs')===beforeText[1],`a text-only save reread the jobs ${await commandCount('get_analysis_jobs')-beforeText[1]} time(s)`);
  await row('確認用の田中').click();await enabled();await register.click();await dialog.waitFor();
  await dialog.getByText('編集後の本文です。',{exact:true}).waitFor();
  await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});await close();
  results.push('a text-only save does not reread voices, and the next speaker modal shows the edited text');
  for(const width of [1280,390]){
    await page.setViewportSize({width,height:900});
    if(width<760){await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));const drawer=page.getByRole('dialog',{name:'話者一覧',exact:true});if(!await drawer.isVisible())await page.getByRole('button',{name:'話者一覧を開く',exact:true}).click();await drawer.waitFor();}
    await row('佐藤').click();await enabled();await register.click();await dialog.waitFor();
    await dialog.evaluate(el=>el.scrollTop=0);
    check(await dialog.evaluate(el=>el.clientWidth>0&&el.scrollWidth<=el.clientWidth),'candidate dialog hidden or overflowing');
    await page.screenshot({path:capturePath(`voice-selection-${width}.png`)});
    await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});await close();
    if(width<760)await page.getByRole('button',{name:'話者一覧を閉じる',exact:true}).click();
  }
  results.push('candidate selection fits desktop and narrow screens');
  return {passed:results.length,results};
}
