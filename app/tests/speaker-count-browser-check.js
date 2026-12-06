// Actual UI, synthetic IPC only. No user audio or native model execution.
async page => {
  const check=(v,m)=>{if(!v)throw Error(m);},results=[];
  await page.route('**/index.html',r=>r.fulfill({contentType:'text/html',body:'<div id="root"></div><script type="module" src="/tests/browser-fixture.js"></script>'}));
  const boot=async(initial=false)=>{
    await page.goto('http://127.0.0.1:1420/index.html');await page.waitForFunction(()=>!!window.monBrowserFixture);
    await page.evaluate(initial=>{const f=window.monBrowserFixture;f.seedRegeneration();f.setMeetingSource('meeting-0','audio_import');f.trackPlan={tracks:[{id:'imported-track',kind:'imported',startUs:0,endUs:30000000}]};if(initial){f.currentId=null;f.draft=null;f.candidateVisible=false;f.analysisFlow.stage='configuration';}f.speakerTestPreferences=JSON.stringify([f.preferences,f.diarizationPreferences]);},initial);
    await page.getByRole('button',{name:'会議A',exact:true}).click();
  };
  const dialog=label=>page.getByRole('dialog',{name:label,exact:true});
  const count=()=>page.getByRole('group',{name:'会議全体の話者数',exact:true});
  const tile=name=>count().getByRole('radio',{name,exact:true});
  const number=()=>count().getByRole('textbox',{name:'11人以上の場合は入力',exact:true});
  const isAuto=()=>tile('自動').isChecked();
  const generate=async(label='文字起こしを再生成')=>{
    await page.getByRole('tabpanel',{name:'文字起こし',exact:true}).getByRole('button',{name:label,exact:true}).click();
    await dialog(label).waitFor();await count().waitFor();
  };
  const accept=async(label='文字起こしを再生成')=>{
    await dialog(label).getByRole('button',{name:label,exact:true}).click();
    await dialog(label).waitFor({state:'hidden'});
    await page.waitForFunction(()=>!!window.monBrowserFixture.regenerationRequest);
  };
  await boot();
  check(await count().count()===0,'speaker selection appears outside its confirmation');
  await generate();check(await isAuto()&&await number().inputValue()==='','new view was not automatic');
  await tile('最大5人').check();await page.getByRole('button',{name:'確認をキャンセル',exact:true}).click();
  check(await page.evaluate(()=>!window.monBrowserFixture.calls.some(c=>c.command==='regenerate_transcription')),'cancel started work');
  await generate();check(await tile('最大5人').isChecked(),'cancel discarded the selected count');
  await accept();
  check(await page.evaluate(()=>{const f=window.monBrowserFixture,r=f.regenerationRequest;return r.numSpeakers===5&&!('speakerCounts' in r)&&JSON.stringify([f.preferences,f.diarizationPreferences])===f.speakerTestPreferences;}),'count did not bind to this generation or changed global settings');
  check(await count().count()===0,'processing retained the count selector');
  results.push('confirmation alone owns speaker selection; cancellation preserves five speakers and confirms without changing global settings');

  await boot(true);await generate('文字起こしを生成');await tile('最大5人').check();
  await page.evaluate(()=>{window.monBrowserFixture.regenerationLostResponse=true;});
  await accept('文字起こしを生成');
  check(await page.evaluate(()=>{const c=window.monBrowserFixture.calls.filter(c=>c.command==='regenerate_transcription');return c.length===1&&c[0].args.request.expected.target===null&&c[0].args.request.numSpeakers===5;}),'initial generation or lost acknowledgement lost the count or duplicated admission');
  results.push('first generation confirms its selected count and freezes one request even when acknowledgement is lost');

  await boot();await generate();check(await isAuto(),'count leaked to a new meeting view');
  await tile('最大4人').check();await accept();
  check(await page.evaluate(()=>window.monBrowserFixture.regenerationRequest.numSpeakers===4),'whole meeting count was not sent');
  await page.evaluate(async()=>{const f=window.monBrowserFixture;f.analysisFlow.stage='diarization';f.analysisFlow.diarizationJob={id:'diarizing',kind:'diarization',state:'paused'};await f.emitNotification();});
  await page.locator('.transcript-generation-host button').filter({hasText:'生成を再開'}).waitFor();
  check(await count().count()===0,'paused processing showed settings outside confirmation');
  results.push('new views default to automatic and paused processing retains resume controls without the old tools modal');

  await boot(true);await generate('文字起こしを生成');await accept('文字起こしを生成');
  check(await page.evaluate(()=>window.monBrowserFixture.regenerationRequest.numSpeakers===null),'automatic selection did not send null');
  results.push('automatic first generation explicitly sends numSpeakers null');
  // 1〜10人はタイル、11〜50人は入力欄。送る値は null か数のまま。
  const sent=()=>page.evaluate(()=>window.monBrowserFixture.regenerationRequest.numSpeakers);
  const go=()=>dialog('文字起こしを再生成').getByRole('button',{name:'文字起こしを再生成',exact:true});
  const reason=()=>count().getByRole('alert');
  await boot();await generate();
  check(await count().getByRole('radio').count()===11,'tiles are not automatic plus one to ten');
  check((await count().getByRole('radio').evaluateAll(radios=>radios.map(r=>r.getAttribute('aria-label')))).join()==='自動,'+Array.from({length:10},(_,i)=>'最大'+(i+1)+'人').join(),'tile names do not read as at-most counts');
  check(await count().locator('.speaker-count-hint').innerText().then(t=>t.includes('上限（最大◯人）')),'maximum meaning is not explained near the tiles');
  check(await tile('最大10人').isEnabled()&&await number().getAttribute('placeholder')==='11〜50','tile range or number field range is wrong');
  await number().fill('24');
  check(await count().getByRole('radio').evaluateAll(radios=>radios.every(r=>!r.checked)),'a valid number left a tile selected');
  check(!await reason().count()&&await go().isEnabled(),'a valid number showed an error or blocked confirmation');
  await tile('最大3人').check();
  check(await number().inputValue()===''&&await tile('最大3人').isChecked(),'choosing a tile kept the number');
  await number().fill('24');await number().fill('');
  check(await isAuto()&&await number().inputValue()==='','emptying the number did not return to automatic');
  for(const [text,part] of [['60','50人まで'],['51','50人まで'],['10','10人以下'],['8','10人以下'],['0','10人以下'],['abc','数字だけ'],['1.5','数字だけ'],['-12','数字だけ']]){
    await number().fill(text);
    check(await reason().count()===1&&(await reason().innerText()).includes(part),'no reason shown for '+text);
    check(await go().isDisabled()&&await number().getAttribute('aria-invalid')==='true','confirmation stayed enabled for '+text);
  }
  await number().fill('60');
  check(await page.evaluate(()=>{const n=document.querySelector('.speaker-count-number input');return n.getAttribute('aria-describedby').split(' ').every(id=>document.getElementById(id));}),'number field description ids do not resolve');
  await tile('最大6人').check();
  check(!await reason().count()&&await go().isEnabled()&&await number().inputValue()==='','choosing a tile did not clear the error and number');
  await number().fill('２４');
  check(await number().inputValue()==='２４'&&await go().isEnabled()&&!await reason().count(),'full-width digits were not accepted');
  await number().press('Tab');
  await page.keyboard.press('Shift+Tab');
  check(await number().evaluate(e=>e===document.activeElement),'number field is not reachable from the keyboard');
  await tile('最大6人').focus();await page.keyboard.press('ArrowRight');
  check(await tile('最大7人').isChecked(),'arrow keys do not move the tile selection');
  await number().fill('50');check(await go().isEnabled(),'fifty was rejected');
  await go().click();await page.waitForFunction(()=>!!window.monBrowserFixture.regenerationRequest);
  check(await sent()===50,'whole meeting count 50 was not sent as a number');
  await boot();await generate();await number().fill('２４');await accept();
  check(await sent()===24,'full-width 24 was not sent as the number 24');
  await boot();await generate();await tile('最大10人').check();await accept();
  check(await sent()===10,'tile ten was not sent as the number 10');
  await boot();await generate();await number().fill('60');await page.getByRole('button',{name:'確認をキャンセル',exact:true}).click();
  check(await page.evaluate(()=>!window.monBrowserFixture.regenerationRequest&&!window.monBrowserFixture.calls.some(c=>c.command==='regenerate_transcription')),'invalid number started work');
  await generate();check(await isAuto()&&!await reason().count()&&await go().isEnabled(),'a discarded invalid number blocked the next confirmation');
  results.push('tiles are automatic and one to ten; eleven or more is a number field; reasons block confirmation; null and numbers are sent as before');
  return {passed:results.length,results};
}
