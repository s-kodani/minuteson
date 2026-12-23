// Actual UI, synthetic IPC only. No user audio or native model execution.
async page => {
  const check=(v,m)=>{if(!v)throw Error(m);},results=[];
  await page.route('**/index.html',r=>r.fulfill({contentType:'text/html',body:'<div id="root"></div><script type="module" src="/tests/browser-fixture.js"></script>'}));
  const boot=async(initial=false)=>{
    await page.goto('http://127.0.0.1:1420/index.html');await page.waitForFunction(()=>!!window.monBrowserFixture);
    await page.evaluate(initial=>{const f=window.monBrowserFixture;f.seedRegeneration();f.selectDiarizationModel();f.setMeetingSource('meeting-0','audio_import');f.trackPlan={tracks:[{id:'imported-track',kind:'imported',startUs:0,endUs:30000000}]};if(initial){f.currentId=null;f.draft=null;f.candidateVisible=false;f.analysisFlow.stage='configuration';}f.speakerTestPreferences=JSON.stringify([f.preferences,f.diarizationPreferences]);},initial);
    await page.getByRole('button',{name:'会議A',exact:true}).click();
  };
  const dialog=label=>page.getByRole('dialog',{name:label,exact:true});
  const count=()=>page.getByRole('group',{name:'会議全体の話者数',exact:true});
  const tile=name=>count().getByRole('radio',{name,exact:true});
  const number=()=>count().getByRole('textbox',{name:'11人以上の場合は入力',exact:true});
  const isAuto=()=>tile('自動').isChecked();
  const panel=()=>page.getByRole('tabpanel',{name:'文字起こし',exact:true});
  const redo=async name=>{await panel().getByRole('button',{name:'解析をやり直す',exact:true}).click();await page.getByRole('menuitem',{name,exact:true}).click();};
  const generate=async()=>{
    await redo('話者分離を実行');
    await dialog('話者分離をやり直す').waitFor();await count().waitFor();
  };
  const accept=async()=>{
    await dialog('話者分離をやり直す').getByRole('button',{name:'置き換えて実行',exact:true}).click();
    await dialog('話者分離をやり直す').waitFor({state:'hidden'});
    await page.waitForFunction(()=>!!window.monBrowserFixture.separationRequest);
  };
  await boot();
  check(await count().count()===0,'speaker selection appears outside its confirmation');
  await generate();check(await isAuto()&&await number().inputValue()==='','new confirmation was not automatic');
  await tile('最大5人').check();await page.getByRole('button',{name:'確認をキャンセル',exact:true}).click();
  check(await page.evaluate(()=>!window.monBrowserFixture.calls.some(c=>c.command==='separate_speakers')),'cancel started work');
  await generate();check(await isAuto(),'a cancelled count was kept for the next confirmation');
  await tile('最大5人').check();await accept();
  check(await page.evaluate(()=>{const f=window.monBrowserFixture,r=f.separationRequest;return r.numSpeakers===5&&!('speakerCounts' in r)&&JSON.stringify([f.preferences,f.diarizationPreferences])===f.speakerTestPreferences;}),'count did not bind to this separation or changed global settings');
  check(await count().count()===0,'processing retained the count selector');
  results.push('separation confirmation alone owns speaker selection, starts automatic and leaves global settings unchanged');

  await boot();await generate();await tile('最大4人').check();
  await page.evaluate(()=>{window.monBrowserFixture.separationLostResponse=true;});
  await accept();
  check(await page.evaluate(()=>{const c=window.monBrowserFixture.calls.filter(c=>c.command==='separate_speakers');return c.length===1&&c[0].args.request.numSpeakers===4;}),'lost acknowledgement lost the count or duplicated admission');
  results.push('a lost acknowledgement keeps one frozen request with its count');

  for(const [initial,label] of [[false,'文字起こしを再生成'],[true,'文字起こしを生成']]){
    await boot(initial);await (initial?panel().getByRole('button',{name:label,exact:true}).click():redo(label));await dialog(label).waitFor();
    check(await count().count()===0,'transcription confirmation still asks for a speaker count');
    await dialog(label).getByRole('button',{name:label,exact:true}).click();
    await page.waitForFunction(()=>!!window.monBrowserFixture.regenerationRequest);
    check(await page.evaluate(()=>!('numSpeakers' in window.monBrowserFixture.regenerationRequest)),'transcription request carries a speaker count');
  }
  results.push('generation and regeneration neither ask for nor send a speaker count');

  await boot();await generate();await accept();
  check(await page.evaluate(()=>window.monBrowserFixture.separationRequest.numSpeakers===null),'automatic selection did not send null');
  results.push('automatic separation explicitly sends numSpeakers null');
  // 1〜10人はタイル、11〜50人は入力欄。送る値は null か数のまま。
  const sent=()=>page.evaluate(()=>window.monBrowserFixture.separationRequest.numSpeakers);
  const go=()=>dialog('話者分離をやり直す').getByRole('button',{name:'置き換えて実行',exact:true});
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
  await go().click();await page.waitForFunction(()=>!!window.monBrowserFixture.separationRequest);
  check(await sent()===50,'whole meeting count 50 was not sent as a number');
  await boot();await generate();await number().fill('２４');await accept();
  check(await sent()===24,'full-width 24 was not sent as the number 24');
  await boot();await generate();await tile('最大10人').check();await accept();
  check(await sent()===10,'tile ten was not sent as the number 10');
  await boot();await generate();await number().fill('60');await page.getByRole('button',{name:'確認をキャンセル',exact:true}).click();
  check(await page.evaluate(()=>!window.monBrowserFixture.separationRequest&&!window.monBrowserFixture.calls.some(c=>c.command==='separate_speakers')),'invalid number started work');
  await generate();check(await isAuto()&&!await reason().count()&&await go().isEnabled(),'a discarded invalid number blocked the next confirmation');
  results.push('tiles are automatic and one to ten; eleven or more is a number field; reasons block confirmation; null and numbers are sent as before');

  // 人数を指定できないモデルでは、人数の欄を出さずに自動で実行する。
  await boot();
  await page.evaluate(()=>{window.monBrowserFixture.diarizationPreferences.payload.standard.backend='nemo-speech-diarization';});
  await redo('話者分離を実行');
  await dialog('話者分離をやり直す').waitFor();
  check(await count().count()===0&&await go().isEnabled(),'a model that decides the speaker count still asks for one');
  await page.screenshot({path:'output/playwright/speaker-count-unavailable.png'});
  await accept();
  check(await sent()===null,'a model without speaker count selection sent a number');
  results.push('a model that decides the speaker count confirms without a selector and sends null');
  return {passed:results.length,results};
}
