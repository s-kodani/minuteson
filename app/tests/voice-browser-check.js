async(page,capturePath)=>{
  const results=[],check=(v,m)=>{if(!v)throw Error(m);};
  await page.getByRole('button',{name:'会議A',exact:true}).click();
  const editor=page.getByRole('region',{name:'文字起こし編集',exact:true});await editor.getByRole('region',{name:'発言本文',exact:true}).waitFor();
  const row=name=>page.getByRole('button',{name:`${name}を編集`,exact:true});
  const speakerDialog=page.getByRole('dialog',{name:'話者の編集',exact:true}),input=speakerDialog.getByRole('textbox',{name:'表示名',exact:true});
  const register=speakerDialog.getByRole('button',{name:'声を登録',exact:true}),add=speakerDialog.getByRole('button',{name:'声を追加',exact:true}),dismiss=speakerDialog.getByRole('button',{name:'対応を解除',exact:true});
  const dialog=page.getByRole('dialog',{name:'声を人物として登録',exact:true});
  const dot=editor.getByRole('img',{name:'照合の候補があります',exact:true});
  const reads=()=>page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==='get_voice_context').length);
  const requests=()=>page.evaluate(()=>window.monVoiceFixture.requests.length);
  const match=state=>page.evaluate(state=>{const f=window.monVoiceFixture;f.matches=[{id:'match-a',speakerId:'speaker-a',personId:'person-a',nameSnapshot:'登録した田中',state,similarity:0.98,modelHash:'a'.repeat(64)}];f.contextRevision++;return f.emitChange();},state);
  const close=async()=>{await page.keyboard.press('Escape');await speakerDialog.waitFor({state:'hidden'});};
  // 照合の結果の表記は選択欄の上、3つのボタンは選択欄の下に1行。名前を適用は黒地、対応を解除は赤地。
  const matchLayout=async label=>{
    const box=locator=>locator.boundingBox();
    const [text,select]=[await box(speakerDialog.locator('.speaker-voice-match > span')),await box(speakerDialog.locator('.speaker-voice-match > select'))];
    const [apply,detach,enroll]=await Promise.all(['名前を適用','対応を解除','声を追加'].map(name=>box(speakerDialog.getByRole('button',{name,exact:true}))));
    check(text.y+text.height<=select.y,`${label}: the match label is not above the select`);
    check([apply,detach,enroll].every(b=>b.y>=select.y+select.height&&Math.abs(b.y-apply.y)<=1)&&apply.x+apply.width<=detach.x&&detach.x+detach.width<=enroll.x,`${label}: the voice buttons are not on one row below the select`);
    const colors=await page.evaluate(()=>{const css=getComputedStyle(document.documentElement),button=name=>[...document.querySelectorAll('.speaker-voice-actions button')].find(b=>b.textContent===name),bg=name=>getComputedStyle(button(name)).backgroundColor,probe=value=>{const e=document.createElement('i');e.style.color=value;document.body.append(e);const c=getComputedStyle(e).color;e.remove();return c;};return {apply:bg('名前を適用'),primary:probe(css.getPropertyValue('--primary')),detach:bg('対応を解除'),danger:probe(css.getPropertyValue('--danger-button'))};});
    check(colors.apply===colors.primary&&colors.detach===colors.danger,`${label}: button colors ${JSON.stringify(colors)}`);
  };
  await page.waitForFunction(()=>window.monBrowserFixture.calls.some(c=>c.command==='get_voice_context'));
  check(await page.getByText('声の登録・照合',{exact:true}).count()===0&&await page.getByRole('button',{name:'登録した声と照合',exact:true}).count()===0,'the retired voice panel remains');
  check(await dot.count()===0,'a speaker without a candidate is marked');
  await page.clock.runFor(2000);const idle=await reads();await page.clock.runFor(10000);
  check(await reads()===idle,'voice context is polled while idle');
  results.push('the speaker list has no voice panel, no mark without a candidate and no periodic voice reads');

  // 何も開いていない間の読み込み失敗は通知しない。話者のモーダルを開くと分かる。
  const failed=page.getByText('合成の声の情報の取得失敗');
  const beforeFailure=await reads();
  await page.evaluate(()=>{window.monVoiceFixture.failContext=true;return window.monVoiceFixture.emitChange();});
  await page.waitForFunction(count=>window.monBrowserFixture.calls.filter(c=>c.command==='get_voice_context').length>count,beforeFailure);
  await page.clock.runFor(1000);
  check(await failed.count()===0,'a background voice read failure is notified while no voice view is open');
  await row('田中').click();await failed.first().waitFor();await close();
  await page.evaluate(()=>{window.monVoiceFixture.failContext=false;return window.monVoiceFixture.emitChange();});
  results.push('background voice read failures stay quiet until the speaker modal is opened');

  await row('佐藤').click();
  await speakerDialog.getByText('登録できる1秒以上の単独音声がありません。',{exact:true}).waitFor();
  check(await register.isDisabled(),'mixed/absent speech is eligible');
  check(await speakerDialog.getByRole('combobox').count()===0&&await speakerDialog.getByRole('button',{name:'名前を適用',exact:true}).count()===0,'a person select is offered with no registered person');await close();
  await row('田中').click();await register.click();await dialog.waitFor();await dialog.getByRole('textbox',{name:'人物名',exact:true}).fill('登録した田中');
  check(await requests()===0,'typing registers a voice');
  await dialog.getByRole('button',{name:'候補1の登録区間を再生して確認',exact:true}).click();
  await page.waitForFunction(()=>window.monBrowserFixture.calls.some(c=>c.command==='prepare_markdown_interval_playback'));
  check(await page.evaluate(()=>{const r=window.monBrowserFixture.calls.find(c=>c.command==='prepare_markdown_interval_playback').args.request;return r.mode==='mixed'&&r.startUs===0&&r.endUs===15000000;}),'voice preview mixes a different track or plays outside the selected interval');
  await page.evaluate(()=>window.monVoiceFixture.failStart=true);await dialog.getByRole('button',{name:'声を登録',exact:true}).click();await dialog.getByRole('alert').waitFor();check(await dialog.getByRole('textbox',{name:'人物名',exact:true}).isEnabled(),'definitive rejection locks enrollment inputs');
  await page.evaluate(()=>{window.monVoiceFixture.failStart=false;window.monVoiceFixture.loseResponse=true;});await dialog.getByRole('button',{name:'声を登録',exact:true}).click();await dialog.getByRole('button',{name:'登録できたか確認',exact:true}).waitFor();
  await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});check(await speakerDialog.isVisible(),'closing enrollment does not return to the speaker modal');await close();
  await row('田中').click();await speakerDialog.getByRole('button',{name:'登録できたか確認',exact:true}).click();
  await speakerDialog.getByText('声の処理中です。完了後に登録できます。',{exact:true}).waitFor();
  check(await requests()===1&&await register.isDisabled(),'lost reply creates duplicate enrollment');await close();
  await page.evaluate(()=>window.monVoiceFixture.complete());
  await row('田中').click();await page.waitForFunction(()=>![...document.querySelectorAll('.speaker-voice button')].find(b=>b.textContent==='声を登録')?.disabled);await close();
  results.push('explicit registration keeps one operation after a lost reply, also after the modals close');

  await match('candidate');await dot.waitFor();
  check(await row('田中').evaluate(node=>document.getElementById(node.getAttribute('aria-describedby'))?.getAttribute('aria-label'))==='照合の候補があります','the mark is not announced with the name');
  check(await dot.getAttribute('title')==='照合の候補があります','the mark has no tooltip');
  for(const state of ['automatic','confirmed','dismissed']){await match(state);await dot.waitFor({state:'hidden'});}
  await match('candidate');await dot.waitFor();
  await row('田中').click();await speakerDialog.getByText('候補：登録した田中',{exact:true}).waitFor();
  await matchLayout('candidate');
  // 人物を選んでいないときは新しい人物として登録し、選んでいるときはその人物に声を追加する。
  const person=speakerDialog.getByRole('combobox',{name:'田中に対応する人物',exact:true});
  await person.selectOption('');await register.waitFor();check(await add.count()===0,'enrollment without a chosen person is labelled as adding');
  await person.selectOption('person-a');await add.waitFor();check(await register.count()===0,'enrollment for a chosen person is labelled as registering');
  check(await input.inputValue()==='田中','uncalibrated matching overwrites a name');
  await speakerDialog.getByRole('button',{name:'名前を適用',exact:true}).click();
  await speakerDialog.getByText('確認済み：登録した田中',{exact:true}).waitFor();
  await page.waitForFunction(()=>document.querySelector('.speaker-name-dialog input')?.value==='登録した田中');
  check(await dot.count()===0,'a confirmed match is still marked');await close();await row('登録した田中').waitFor();
  results.push('only a candidate is marked, and applying it updates the name while the modal stays open');

  await row('登録した田中').click();await input.fill('まだ確定していない名前');
  const saves=()=>page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==='save_transcript_draft').length);
  const saveCount=await saves();
  await page.evaluate(()=>window.monVoiceFixture.emitChange());
  check(await saves()===saveCount,'background result saved an unconfirmed name');
  check(await input.inputValue()==='まだ確定していない名前','background result lost pending name');await close();
  results.push('background voice results preserve pending text and never confirm an unfinished name');

  await row('登録した田中').click();await dismiss.waitFor();
  await page.waitForFunction(()=>![...document.querySelectorAll('.speaker-voice button')].some(b=>b.disabled));
  const [left,right]=[await dismiss.boundingBox(),await add.boundingBox()];
  check(Math.abs(left.y-right.y)<=1&&left.x+left.width<=right.x,'dismiss and register are not on one row');
  await dismiss.click();await speakerDialog.getByText('対応を解除済み',{exact:true}).waitFor();
  await page.waitForFunction(()=>document.querySelector('.speaker-name-dialog input')?.value==='話者A');
  check(await dismiss.count()===0,'a dismissed match can be dismissed again');
  check(await speakerDialog.getByRole('combobox').inputValue()===''&&await speakerDialog.getByRole('button',{name:'名前を適用',exact:true}).isDisabled()&&await register.isVisible(),'a dismissed speaker cannot choose a person again');
  results.push('confirmed identity can be detached without training the registry');

  // 名前が未設定の話者の欄には既定の名前が入る。そのままでは、名前にも登録する人物名にもしない。
  const storedName=()=>page.evaluate(()=>window.monBrowserFixture.draft.payload.speaker_names.find(n=>n.speaker_id==='speaker-a')?.display_name);
  const personName=dialog.getByRole('textbox',{name:'人物名',exact:true});
  const untouched=await saves();
  await register.click();await dialog.waitFor();
  check(await personName.inputValue()==='','enrollment took over the default name');
  check(await saves()===untouched,'a voice operation saved the untouched default name');
  await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});
  await input.fill(' 話者A ');await register.click();await dialog.waitFor();
  check(await personName.inputValue()===''&&await storedName()===null,'a padded default name was treated as a name');
  await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});
  await speakerDialog.getByRole('button',{name:'保存',exact:true}).click();await speakerDialog.waitFor({state:'hidden'});
  check(await storedName()===null,'saving the default name set a name');
  await row('話者A').click();await dismiss.waitFor({state:'hidden'});
  check(await input.inputValue()==='話者A','reopening an unnamed speaker lost the default name');
  results.push('the default name is prefilled but is neither saved as a name nor taken into enrollment');

  await input.fill('入力途中の名前');await register.click();await dialog.waitFor();
  check(await dialog.getByRole('textbox',{name:'人物名',exact:true}).inputValue()==='入力途中の名前','enrollment lost the typed name');
  check(await page.evaluate(()=>window.monBrowserFixture.draft.payload.speaker_names.some(n=>n.display_name==='入力途中の名前')),'typed name was not saved before the voice operation');
  await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});check(await input.inputValue()==='入力途中の名前','returning from enrollment lost the name');await close();
  results.push('voice operations save the typed name first and keep the speaker modal open');

  // 戻り先の「声を登録」が使えないときは見出しへ戻る。その枠はキーボードで操作したときだけ出す。
  const candidates=await page.evaluate(()=>window.monVoiceFixture.candidates);
  const setCandidates=list=>page.evaluate(list=>{const f=window.monVoiceFixture;f.candidates=list;f.contextRevision++;return f.emitChange();},list);
  const heading=speakerDialog.getByRole('heading',{name:'話者の編集',exact:true});
  for(const operation of ['mouse','keyboard']){
    await setCandidates(candidates);await row('入力途中の名前').click();
    await page.waitForFunction(()=>[...document.querySelectorAll('.speaker-voice button')].find(b=>b.textContent==='声を登録')?.disabled===false);
    if(operation==='mouse')await register.click();else{await register.focus();await page.keyboard.press('Enter');}
    await dialog.waitFor();await setCandidates([]);await dialog.getByText('登録できる1秒以上の単独音声がありません。',{exact:true}).waitFor();
    if(operation==='mouse')await dialog.getByRole('button',{name:'確認をキャンセル',exact:true}).click();else await page.keyboard.press('Escape');
    await dialog.waitFor({state:'hidden'});
    await page.waitForFunction(()=>document.activeElement?.textContent==='話者の編集');
    const outline=await heading.evaluate(element=>getComputedStyle(element).outlineStyle);
    check(operation==='mouse'?outline==='none':outline!=='none',`${operation}: heading outline after returning is ${outline}`);
    await close();
  }
  await setCandidates(candidates);
  results.push('the heading that receives focus back shows its outline only for keyboard operation');

  await match('automatic');
  for(const width of [1280,390]){
    await page.setViewportSize({width,height:900});
    const narrow=width<760,drawer=page.getByRole('dialog',{name:'話者一覧',exact:true});
    // 横の一覧にフォーカスがあると、狭くしたときに引き出しが開いたままになる。
    if(narrow){await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));if(!await drawer.isVisible())await page.getByRole('button',{name:'話者一覧を開く',exact:true}).click();await drawer.waitFor();}
    await row('入力途中の名前').click();await speakerDialog.getByText('自動識別：登録した田中',{exact:true}).waitFor();
    await page.waitForFunction(()=>![...document.querySelectorAll('.speaker-voice button')].some(b=>b.disabled));await matchLayout(`automatic at ${width}px`);
    check(await speakerDialog.evaluate(el=>el.scrollWidth<=el.clientWidth),'speaker modal overflows');await page.screenshot({path:capturePath(`voice-${width}.png`)});
    await add.click();await dialog.waitFor();check(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth),'enrollment dialog overflows');
    check(await dialog.getByRole('combobox',{name:'登録先',exact:true}).inputValue()==='person-a','adding a voice does not preselect the chosen person');
    const ratio=await dialog.locator('.common-modal-body > p').first().evaluate(el=>parseFloat(getComputedStyle(el).fontSize)/parseFloat(getComputedStyle(document.documentElement).fontSize));check(Math.abs(ratio-0.85)<0.01,'enrollment text size changed: '+ratio);
    await page.screenshot({path:capturePath(`voice-enrollment-${width}.png`)});
    await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});await close();
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'voice controls overflow');
    if(narrow)await page.getByRole('button',{name:'話者一覧を閉じる',exact:true}).click();
  }
  results.push('speaker modal and enrollment open on desktop and over the narrow speaker drawer, with the match label above the select and the voice buttons on one row below it');
  await page.setViewportSize({width:1280,height:900});
  await page.evaluate(()=>{window.monVoiceFixture.supported=false;});
  await row('入力途中の名前').click();await speakerDialog.getByRole('heading',{name:'声',exact:true}).waitFor({state:'hidden'});
  check(await register.count()===0&&await add.count()===0,'unsupported OS still offers voice registration');await close();
  await page.evaluate(()=>{window.monVoiceFixture.supported=true;});
  results.push('the voice section is hidden where voices are unsupported');
  // 照合結果のない話者でも、登録した人物を選んで名前を適用できる。声は登録しない。
  await row('佐藤').click();const other=speakerDialog.getByRole('combobox',{name:'佐藤に対応する人物',exact:true});await other.waitFor();
  const apply=speakerDialog.getByRole('button',{name:'名前を適用',exact:true});
  check(await other.inputValue()===''&&await apply.isDisabled()&&await speakerDialog.locator('.speaker-voice-match > span').count()===0&&await dismiss.count()===0,'an unmatched speaker shows a result or can apply without a person');
  await page.waitForFunction(()=>![...document.querySelectorAll('.speaker-voice select')].some(e=>e.disabled));
  await other.selectOption('person-a');await add.waitFor();check(await apply.isEnabled(),'choosing a person does not enable applying the name');
  const voiceRequests=await requests();await apply.click();
  await speakerDialog.getByText('確認済み：登録した田中',{exact:true}).waitFor();
  await page.waitForFunction(()=>document.querySelector('.speaker-name-dialog input')?.value==='登録した田中');
  check(await page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==='decide_voice_match').at(-1).args.personId)==='person-a'&&await requests()===voiceRequests,'manual linking sent the wrong person or registered a voice');
  await dismiss.waitFor();await close();
  results.push('an unmatched speaker can be linked to a registered person and gets the name without registering a voice');
  await page.setViewportSize({width:1280,height:900});await page.locator('.sidebar').getByRole('button',{name:'ボイス一覧',exact:true}).click();
  const settings=page.getByRole('region',{name:'ボイス一覧',exact:true});await settings.getByText('登録した田中',{exact:true}).waitFor();
  await settings.getByRole('button',{name:'名前を変更',exact:true}).click();const rename=page.getByRole('dialog',{name:'登録した人物名を変更',exact:true});await rename.getByRole('textbox',{name:'人物名',exact:true}).fill('台帳の名前');await rename.getByRole('button',{name:'保存',exact:true}).click();await rename.waitFor({state:'hidden'});await settings.getByText('台帳の名前',{exact:true}).waitFor();
  await settings.getByRole('button',{name:'登録音声の一覧',exact:true}).click();const samples=page.getByRole('dialog',{name:'登録音声の一覧',exact:true});
  await samples.getByRole('button',{name:'登録区間1の声を削除',exact:true}).click();await page.getByRole('dialog',{name:'この声を削除',exact:true}).getByRole('button',{name:'この声を削除',exact:true}).click();await samples.getByText('登録音声はありません。',{exact:true}).waitFor();check((await samples.innerText()).includes('0区間'),'the detail kept the deleted sample');
  await samples.getByRole('button',{name:'登録音声の一覧を閉じる',exact:true}).click();await samples.waitFor({state:'hidden'});await settings.getByText('登録モデルなし',{exact:true}).waitFor();
  await settings.getByRole('button',{name:'人物と声を削除',exact:true}).click();const deletion=page.getByRole('dialog',{name:'人物と声を削除',exact:true});await deletion.getByRole('button',{name:'人物と声を削除',exact:true}).click();await deletion.waitFor({state:'hidden'});await settings.getByText('登録した話者はいません。',{exact:true}).waitFor();
  results.push('voice library rename, sample deletion and confirmed person deletion persist');
  return {passed:results.length,results};
}
