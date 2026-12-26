// Production UI with synthetic voices and silent PCM; no user DB or sound.
async (page,capturePath) => {
  const results=[],check=(value,message)=>{if(!value)throw Error(message);};
  const nav=page.getByRole('navigation',{name:'メインナビゲーション',exact:true});
  const library=page.getByRole('region',{name:'ボイス一覧',exact:true});
  const calls=command=>page.evaluate(command=>window.monBrowserFixture.calls.filter(c=>c.command===command),command);
  // 登録音声の再生と削除は、人物の行から開くモーダルで行う。
  const detail=page.getByRole('dialog',{name:'登録音声の一覧',exact:true});
  const openDetail=async person=>{await person.getByRole('button',{name:'登録音声の一覧',exact:true}).click();await detail.waitFor();};
  const closeDetail=async()=>{await detail.getByRole('button',{name:'登録音声の一覧を閉じる',exact:true}).click();await detail.waitFor({state:'hidden'});};
  const sample=number=>detail.getByRole('button',{name:`登録区間${number}を再生`,exact:true});
  // 声の削除は、モーダルの中の確認画面で確定してから行う。
  const removal=page.getByRole('dialog',{name:'この声を削除',exact:true});
  const askRemoval=async number=>{await detail.getByRole('button',{name:`登録区間${number}の声を削除`,exact:true}).click();await removal.waitFor();};
  const removeSample=async number=>{await askRemoval(number);await removal.getByRole('button',{name:'この声を削除',exact:true}).click();await detail.waitFor();};
  const player=detail.getByRole('group',{name:'登録した声の再生',exact:true});
  const released=()=>page.waitForFunction(()=>Object.keys(window.monBrowserFixture.meetingAudio.sessions).length===0);
  await nav.getByRole('button',{name:'ボイス一覧',exact:true}).click();
  await library.getByText('登録した話者はいません。',{exact:true}).waitFor();
  check(await nav.getByRole('button',{name:'ボイス一覧',exact:true}).getAttribute('aria-current')==='page','voice navigation is not selected');
  check((await calls('prepare_voice_sample_playback')).length===0,'opening the library started playback');
  check(await library.getByRole('button',{name:'再試行',exact:true}).count()===0,'normal library shows a storage retry');
  results.push('sidebar opens the voice library with an empty state and no automatic playback');

  await page.evaluate(()=>{
    const sample=(id,startUs,endUs,patch={})=>({id,modelHash:'a'.repeat(64),extractorVersion:'test',sourceMeetingId:'meeting-0',sourceAvailable:true,audioAvailable:true,audioStorageState:"ready",startUs,endUs,createdAt:0,...patch});
    window.monVoiceFixture.people=[
      {id:'person-a',name:'田中',version:1,samples:[sample('voice-a',1_500_000,4_500_000,{sourceAvailable:false,sourceMeetingId:null}),sample('voice-missing',0,2_000_000,{sourceAvailable:false,audioAvailable:false,audioStorageState:"unavailable",sourceMeetingId:null})]},
      {id:'person-b',name:'佐藤',version:1,samples:[sample('voice-imported',7_000_000,11_000_000,{sourceMeetingId:'meeting-1',trackKind:'imported'})]}
    ];
    window.monBrowserFixture.preparation.strict=true;
    window.monBrowserFixture.preparation.responsive=true;
  });
  await library.getByRole('button',{name:'ボイス一覧を再読込',exact:true}).click();
  const tanaka=library.getByRole('region',{name:'田中',exact:true}),sato=library.getByRole('region',{name:'佐藤',exact:true});
  await tanaka.waitFor();await sato.waitFor();
  check(await library.locator('.voice-sample').count()===0,'the list still shows samples');
  await openDetail(tanaka);
  check((await detail.innerText()).includes('「田中」の登録音声')&&(await detail.innerText()).includes('人物ID person-a · 2区間'),'the detail does not identify the person');
  check(await sample(2).isDisabled(),'missing source can be played');
  check(await detail.getByText('登録元の音声がないため再生できません。',{exact:true}).count()===1,'only the sample without audio must explain why it cannot play');
  await sample(1).click();
  await player.getByRole('button',{name:'一時停止',exact:true}).waitFor();
  check(await player.locator('.info-trigger,.heading-with-info').count()===0&&!(await player.innerText()).includes('登録した声の音声区間'),'voice bar shows a source name or help');
  check(await page.evaluate(()=>{
    const f=window.monBrowserFixture,c=f.calls.find(c=>c.command==='prepare_voice_sample_playback'),info=Object.values(f.meetingAudio.sessions)[0];
    return c.args.sampleId==='voice-a'&&Object.keys(c.args).sort().join(',')==='preparationId,sampleId'&&info.startUs===1_500_000&&info.endUs===4_500_000&&info.trackKind==='processed';
  }),'playback did not use only the saved sample identity and interval');
  await player.getByRole('button',{name:'一時停止',exact:true}).click();
  await player.getByRole('button',{name:'再生',exact:true}).waitFor();
  await player.getByRole('slider',{name:'登録区間内の再生位置',exact:true}).focus();
  await page.keyboard.press('Home');await page.keyboard.press('ArrowRight');
  await player.getByRole('combobox',{name:'速度',exact:true}).selectOption('1.5');
  results.push('registered people list their samples; available samples play the saved interval with pause seek and speed controls');

  await closeDetail();await released();
  check(await tanaka.getByRole('button',{name:'登録音声の一覧',exact:true}).evaluate(el=>el===document.activeElement),'closing the detail lost the focus');
  await openDetail(sato);
  check(await player.count()===0,'a closed sample player came back');
  await sample(1).click();
  await player.getByRole('button',{name:'一時停止',exact:true}).waitFor();
  await page.waitForFunction(()=>Object.values(window.monBrowserFixture.meetingAudio.sessions).length===1);
  check(await page.evaluate(()=>Object.values(window.monBrowserFixture.meetingAudio.sessions)[0].trackKind==='processed'),'another source track was mixed into the imported sample');
  await page.keyboard.press('Escape');await detail.waitFor({state:'hidden'});await released();
  await nav.getByRole('button',{name:'会議一覧',exact:true}).click();
  await page.waitForFunction(()=>Object.keys(window.monBrowserFixture.meetingAudio.sessions).length===0);
  await page.getByRole('button',{name:'前の画面へ戻る',exact:true}).click();
  await tanaka.waitFor();
  results.push('closing the detail stops playback and restores focus; history returns to the library');

  await page.evaluate(()=>{window.monVoiceFixture.failPeople=true;});
  await library.getByRole('button',{name:'ボイス一覧を再読込',exact:true}).click();
  await page.getByRole('alert').filter({hasText:'合成のボイス一覧取得失敗'}).waitFor();
  check(await tanaka.isVisible(),'read failure cleared the previous list');
  await page.evaluate(()=>{window.monVoiceFixture.failPeople=false;window.monVoiceFixture.corruptSample={endUs:999999};});
  await library.getByRole('button',{name:'ボイス一覧を再読込',exact:true}).click();
  const reads=(await calls('read_playback_chunk')).length;
  await openDetail(tanaka);
  await sample(1).click();
  await page.waitForFunction(()=>window.monBrowserFixture.notifications().some(n=>n.message.includes('確認した登録区間')));
  check((await calls('read_playback_chunk')).length===reads,'invalid sample response read PCM');
  await page.waitForFunction(()=>Object.keys(window.monBrowserFixture.meetingAudio.sessions).length===0);
  await page.evaluate(()=>{window.monVoiceFixture.corruptSample=null;window.monVoiceFixture.holdSample=true;});
  await sample(1).click();
  await page.waitForFunction(()=>window.monVoiceFixture.pendingSamples.length===1);
  await player.getByRole('button',{name:'再生準備を取り消す',exact:true}).click();
  await page.waitForFunction(()=>Object.keys(window.monBrowserFixture.preparation.reservations).length===0);
  check((await calls('read_playback_chunk')).length===reads,'cancelled preparation read PCM');
  await page.evaluate(()=>{window.monVoiceFixture.holdSample=false;window.monVoiceFixture.pendingSamples=[];});
  results.push('failed list refresh retains rows; mismatched or cancelled audio preparations release without reading PCM');

  await closeDetail();
  await tanaka.getByRole('button',{name:'名前を変更',exact:true}).click();
  const rename=page.getByRole('dialog',{name:'登録した人物名を変更',exact:true});
  await rename.getByRole('textbox',{name:'人物名',exact:true}).fill('登録者の田中');
  await rename.getByRole('button',{name:'保存',exact:true}).click();await rename.waitFor({state:'hidden'});
  const renamed=library.getByRole('region',{name:'登録者の田中',exact:true});await renamed.waitFor();
  await openDetail(renamed);
  await sample(1).click();
  await player.getByRole('button',{name:'一時停止',exact:true}).waitFor();
  await askRemoval(1);
  check((await removal.innerText()).includes('対象: 「登録者の田中」の登録区間1'),'the confirmation does not name the voice');
  await removal.getByRole('button',{name:'確認をキャンセル',exact:true}).click();await detail.waitFor();
  check((await detail.innerText()).includes('2区間')&&await page.evaluate(()=>window.monVoiceFixture.people.find(p=>p.id==='person-a').samples.length)===2,'cancelling the confirmation deleted the voice');
  check(await detail.getByRole('button',{name:'登録区間1の声を削除',exact:true}).evaluate(el=>el===document.activeElement),'cancelling the confirmation lost the focus');
  await removeSample(1);
  await page.waitForFunction(()=>Object.keys(window.monBrowserFixture.meetingAudio.sessions).length===0);
  await detail.getByText('人物ID person-a · 1区間',{exact:true}).waitFor();
  check(await player.count()===0,'deleting a sample kept its player');
  check(await sample(1).isDisabled(),'deleted sample was replaced with another playable range');
  await closeDetail();
  results.push('person renaming persists and deleting the playing sample needs a confirmation and stops audio before removing it');

  for(const width of [1280,390]){
    await page.setViewportSize({width,height:900});
    const boxes=await sato.evaluate(el=>[...el.children].map(child=>{const box=child.getBoundingClientRect();return {left:box.left,right:box.right,middle:box.top+box.height/2};}));
    if(width===1280)check(boxes.every((box,i)=>Math.abs(box.middle-boxes[0].middle)<=2&&(!i||boxes[i-1].right<=box.left))&&(await sato.boundingBox()).height<=60,'the person does not fit one line');
    check(await sato.evaluate(el=>el.scrollWidth<=el.clientWidth),'the person row overflows');
    await page.screenshot({path:capturePath(`voice-library-list-${width}.png`)});
    await openDetail(sato);
    await sample(1).click();
    await player.getByRole('button',{name:'一時停止',exact:true}).waitFor();
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'voice library overflows the screen');
    check(await detail.evaluate(el=>el.scrollWidth<=el.clientWidth),'sample controls overflow the detail');
    await page.screenshot({path:capturePath(`voice-library-${width}.png`)});
    await closeDetail();
  }
  await nav.getByRole('button',{name:'会議一覧',exact:true}).click();
  await page.waitForFunction(()=>Object.keys(window.monBrowserFixture.meetingAudio.sessions).length===0);
  check((await calls('start_voice_job')).length===0,'library actions enrolled or re-extracted voices');
  results.push('the library and player fit desktop and narrow screens without retraining voices');
  await page.setViewportSize({width:1280,height:900});
  await page.getByRole('button',{name:'会議A',exact:true}).click();
  const editor=page.getByRole('region',{name:'文字起こし編集',exact:true});
  await editor.getByRole('button',{name:'00:00:00の発言を編集',exact:true}).click();
  const pending=editor.getByRole('textbox',{name:'00:00:00の発言',exact:true});
  await pending.fill('ボイス一覧への移動前の未保存本文');
  await page.evaluate(()=>{window.monBrowserFixture.failSave=true;});
  await nav.getByRole('button',{name:'ボイス一覧',exact:true}).click();
  await editor.getByRole('button',{name:'保存を再試行',exact:true}).waitFor();
  check(await library.count()===0&&await pending.inputValue()==='ボイス一覧への移動前の未保存本文','voice navigation discarded a failed draft save');
  await page.evaluate(()=>{window.monBrowserFixture.failSave=false;});
  await editor.getByRole('button',{name:'保存を再試行',exact:true}).click();
  await pending.waitFor({state:'hidden'});
  await nav.getByRole('button',{name:'ボイス一覧',exact:true}).click();
  await renamed.waitFor();
  results.push('voice navigation waits for draft saving and preserves failed edits for retry');
  await page.evaluate(()=>{window.monVoiceFixture.people=[];window.monVoiceFixture.cleanupPending=true;});
  await nav.getByRole('button',{name:'会議一覧',exact:true}).click();
  await nav.getByRole('button',{name:'ボイス一覧',exact:true}).click();
  await library.getByText('登録音声の削除が完了していません。',{exact:true}).waitFor();
  await library.getByRole('button',{name:'再試行',exact:true}).click();
  await library.getByRole('button',{name:'再試行',exact:true}).waitFor({state:'hidden'});
  check(await page.evaluate(()=>!window.monVoiceFixture.cleanupPending),'orphan cleanup was not retried');
  results.push('native cleanup status exposes retry after an empty library is remounted');
  await page.evaluate(()=>{
    const sample=(id,modelHash,modelName,startUs)=>({id,modelHash,modelName,extractorVersion:'test',sourceMeetingId:'meeting-0',sourceAvailable:true,audioAvailable:true,audioStorageState:'ready',startUs,endUs:startUs+3_000_000,createdAt:0});
    const eres='1a331345'.padEnd(64,'0'),titan='ad4a1802'.padEnd(64,'0');
    window.monVoiceFixture.people=[
      {id:'person-c',name:'高橋',version:1,samples:[sample('t1',titan,'NVIDIA TitaNet small',0),sample('e2',eres,'3D-Speaker ERes2Net base',10_000_000),sample('t3',titan,'NVIDIA TitaNet small',20_000_000)]},
      {id:'person-d',name:'伊藤',version:1,samples:[sample('e1',eres,'3D-Speaker ERes2Net base',0)]},
      {id:'person-e',name:'渡辺',version:1,samples:[]},
    ];
  });
  await library.getByRole('button',{name:'ボイス一覧を再読込',exact:true}).click();
  const models=library.getByRole('combobox',{name:'モデル',exact:true});
  const takahashi=library.getByRole('region',{name:'高橋',exact:true}),ito=library.getByRole('region',{name:'伊藤',exact:true}),watanabe=library.getByRole('region',{name:'渡辺',exact:true});
  await takahashi.waitFor();
  const count=text=>library.getByText(text,{exact:true}).waitFor();
  check(await models.inputValue()===''&&JSON.stringify(await models.locator('option').allTextContents())===JSON.stringify(['すべてのモデル','3D-Speaker ERes2Net base','NVIDIA TitaNet small']),'model choices are not the registered models');
  await count('3人');
  await models.selectOption({label:'NVIDIA TitaNet small'});
  await count('1人');
  check(await ito.count()===0&&await watanabe.count()===0,'people without the selected model remain');
  await openDetail(takahashi);
  check(await sample(1).count()===1&&await sample(2).count()===0&&await sample(3).count()===1,'samples are not filtered with their original numbers');
  await detail.getByText('登録区間 3 · 20秒〜23秒').waitFor();
  check((await detail.innerText()).includes('3区間'),'the detail does not show the whole-person count');
  await closeDetail();
  check((await takahashi.locator('.voice-person-models').innerText()).includes('登録モデル NVIDIA TitaNet small / 3D-Speaker ERes2Net base'),'the person row does not show whole-person values');
  results.push('the model filter lists registered models and narrows people and samples while keeping numbers and totals');

  await models.selectOption({label:'3D-Speaker ERes2Net base'});
  await count('2人');

  for(const width of [1280,390]){
    await page.setViewportSize({width,height:900});
    const box=locator=>locator.boundingBox();
    const select=await box(models),total=await box(library.getByText('2人',{exact:true})),reload=await box(library.getByRole('button',{name:'ボイス一覧を再読込',exact:true})),row=await box(library.locator('.voice-library-actions'));
    check(select.x+select.width<=total.x&&total.x+total.width<=reload.x&&Math.abs(reload.x+reload.width-row.x-row.width)<=1,`${width}: model choice, count and reload are out of order`);
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),`${width}: the model filter overflows the screen`);
  }
  await page.setViewportSize({width:1280,height:900});
  results.push('the model choice sits left of the count with reload at the end on desktop and narrow screens');

  await nav.getByRole('button',{name:'会議一覧',exact:true}).click();
  await nav.getByRole('button',{name:'ボイス一覧',exact:true}).click();
  await takahashi.waitFor();
  check(await models.inputValue()==='','the model selection survived leaving the library');
  await models.selectOption({label:'NVIDIA TitaNet small'});
  await openDetail(takahashi);
  await removeSample(1);
  await sample(2).waitFor();
  await page.waitForFunction(()=>window.monVoiceFixture.people[0].samples.length===2);
  await count('1人');
  check(await models.inputValue()!=='','deleting one of several samples reset the model selection');
  await removeSample(2);
  await count('3人');
  await closeDetail();
  check(await models.inputValue()===''&&await models.locator('option').count()===2,'deleting the last sample of a model kept it selected');
  await models.selectOption({label:'3D-Speaker ERes2Net base'});
  await page.evaluate(()=>{window.monVoiceFixture.people=window.monVoiceFixture.people.filter(p=>p.id==='person-e');});
  await library.getByRole('button',{name:'ボイス一覧を再読込',exact:true}).click();
  await watanabe.waitFor();
  check(await models.inputValue()===''&&await models.locator('option').count()===1,'reload without the model kept it selected');
  results.push('the model selection is not saved and returns to all models after its last voice disappears');
  return {passed:results.length,results};
}
