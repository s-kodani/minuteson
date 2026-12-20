// Synthetic timeline only: never starts microphone capture or audio playback.
async page => {
  const results = [], check = (value, message) => { if (!value) throw Error(message); };
  const editor = page.getByRole("region", {name:"文字起こし編集",exact:true});
  await page.getByRole("button", {name:"会議A",exact:true}).click();
  check(await page.getByRole("button", {name:"再生設定",exact:true}).count() === 0, "removed playback settings remain");
  results.push("playback has no retired settings entry");
  await editor.getByRole("button", {name:"00:00:00の発言を編集",exact:true}).click();
  const input = editor.getByRole("textbox", {name:"00:00:00の発言",exact:true});
  await input.fill("未保存の点検日を保持する");
  const before = await input.evaluate(el => {
    el.setSelectionRange(2,5);
    window.monHighlightInput = el;
    return {start:el.selectionStart,end:el.selectionEnd,scroll:el.closest(".utterance-list").scrollTop};
  });
  await page.evaluate(async () => {
    const {playbackTimeline} = await import("/src/playback-follow.ts");
    playbackTimeline.publish({owner:"synthetic-check",session:"check",meetingId:"meeting-0",analysisId:"analysis",utteranceId:"speech-a",scope:"utterance",timeUs:1_000_000,playing:true,trackKind:"mic"});
  });
  await editor.locator('[data-utterance-id="speech-a"].utterance-playing').waitFor();
  for (const colorScheme of ["light","dark"]) await page.emulateMedia({colorScheme});
  check(await input.evaluate((el, expected) => el === window.monHighlightInput && document.activeElement === el
    && el.value === "未保存の点検日を保持する" && el.selectionStart === expected.start && el.selectionEnd === expected.end
    && el.closest(".utterance-list").scrollTop === expected.scroll, before), "highlight/theme moved the editor, selection or scroll");
  results.push("synthetic playback emphasis and theme preserve input focus selection and scroll");
  await page.evaluate(async () => { (await import("/src/playback-follow.ts")).playbackTimeline.release("synthetic-check"); });
  await page.waitForFunction(() => !document.querySelector(".utterance-playing"));
  check(await input.inputValue() === "未保存の点検日を保持する", "stopping emphasis lost pending text");
  await editor.getByRole("button", {name:"キャンセル",exact:true}).click();
  results.push("ending emphasis preserves pending text and individual editing remains available");
  const nav = page.getByRole("navigation", {name:"メインナビゲーション",exact:true});
  await nav.getByRole("button", {name:"会議一覧",exact:true}).click();
  // 仮想化が必ず効く件数。発言 i は 2i+1〜2i+2 秒で、間の 1 秒と最初の発言の前は無音。
  await page.evaluate(() => window.monBrowserFixture.setUtterances(Array.from({length:250}, (_,i) => ({
    id:`synthetic-${i}`,trackId:"microphone",startUs:(2*i+1)*1_000_000,endUs:(2*i+2)*1_000_000,
    recognizedText:`発言${i}`,effectiveText:`発言${i}`,attributionState:"assigned",speakerIds:[i%2?"speaker-b":"speaker-a"]
  }))));
  await page.getByRole("button", {name:"会議A",exact:true}).click();
  const utteranceCount=async()=>Number(await editor.getByRole("listitem").first().getAttribute("aria-setsize"));
  await editor.locator('[data-utterance-id="synthetic-0"]').waitFor();
  check(await utteranceCount()===250&&await editor.locator('.transcript-pages').count()===0,"utterances remain paginated");
  const header=page.locator('.transcript-primary-heading');
  const jump=header.getByRole('button',{name:'再生位置へ移動',exact:true});
  const list=editor.getByRole('region',{name:'発言本文',exact:true});
  const row=i=>editor.locator(`[data-utterance-id="synthetic-${i}"]`);
  const settle=()=>page.clock.runFor(300);
  const scrollTop=()=>list.evaluate(el=>el.scrollTop);
  const inList=i=>list.evaluate((el,id)=>{
    const target=el.querySelector(`[data-utterance-id="${id}"]`);if(!target)return false;
    const r=target.getBoundingClientRect(),box=el.getBoundingClientRect();return r.height>0&&r.top>=box.top-1&&r.bottom<=box.bottom+1;
  },`synthetic-${i}`);
  // 入力の後のスクロール（なめらかな送りを含む）と高さの実測が落ち着くまで、実時間で待つ。
  const pause=async()=>{await new Promise(resolve=>setTimeout(resolve,100));await settle();};
  const rest=async()=>{
    let last=await scrollTop();
    for(let i=0;i<40;i++){await pause();const next=await scrollTop();if(next===last)return;last=next;}
    throw Error('list did not come to rest');
  };
  const shows=async(i,message)=>{await rest();check(await inList(i),message);};
  // 位置の補正では scrollTop が変わるので、見えている行が画面上で動いていないかで判定する。
  const view=id=>list.evaluate((el,id)=>{
    const top=el.getBoundingClientRect().top;
    const target=id?el.querySelector(`[data-utterance-id="${id}"]`):[...el.querySelectorAll('[data-utterance-id]')].find(node=>node.getBoundingClientRect().bottom>top);
    return target?{id:target.dataset.utteranceId,offset:target.getBoundingClientRect().top-top}:null;
  },id);
  const stays=async(action,message)=>{
    await rest();const before=await view();await action();await rest();const after=await view(before.id);
    check(after&&Math.abs(after.offset-before.offset)<1,`${message} (${JSON.stringify(before)} -> ${JSON.stringify(after)})`);
  };
  // middle(i) は発言 i の途中、gap(i) は発言 i の後の無音。
  const middle=i=>(2*i+1.5)*1_000_000,gap=i=>(2*i+2.5)*1_000_000;
  const publish=(timeUs,playing,patch={})=>page.evaluate(async value=>{
    (await import('/src/playback-follow.ts')).playbackTimeline.publish(value);
  },{owner:'synthetic-check',session:'jump',meetingId:'meeting-0',analysisId:null,utteranceId:null,scope:'meeting',timeUs,playing,trackKind:'mixed',...patch});
  const release=()=>page.evaluate(async()=>{(await import('/src/playback-follow.ts')).playbackTimeline.release('synthetic-check');});
  const toEnd=()=>list.evaluate(el=>{el.scrollTop=el.scrollHeight;});

  await toEnd();await settle();
  check(await jump.isEnabled(),'jump disabled before any playback');
  await jump.click();await shows(0,'jump without a position did not show the first utterance');
  results.push('jump is available before playback and shows the first utterance');

  const editButton=editor.getByRole('button',{name:'00:00:01の発言を編集',exact:true});
  await editButton.click();
  const pending=editor.getByRole('textbox',{name:'00:00:01の発言',exact:true});await pending.fill('ジャンプ中も保持する本文');
  await page.getByRole('searchbox',{name:'発言を検索',exact:true}).fill('発言0');
  const saved=await page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==='save_transcript_draft').length);
  await publish(middle(202),false);
  check(await jump.isEnabled(),'jump disabled while paused');
  await jump.click();await row(202).waitFor();
  check(await page.getByRole('searchbox',{name:'発言を検索',exact:true}).inputValue()===''&&await utteranceCount()===250,'explicit jump did not reveal all matching rows');
  await shows(202,'jump did not scroll to the target');
  check(await pending.inputValue()==='ジャンプ中も保持する本文'&&await page.evaluate(()=>window.monBrowserFixture.calls.filter(c=>c.command==='save_transcript_draft').length)===saved,'jump saved or lost pending input');
  results.push('header jump reveals a filtered playback target without saving or losing pending text');
  await editor.getByRole('button',{name:'キャンセル',exact:true}).click();

  await publish(gap(120),false);await jump.click();await shows(120,'jump between utterances did not show the previous one');
  await publish(500_000,false);await jump.click();await shows(0,'jump before the first utterance did not show it');
  await publish(middle(120),true,{meetingId:'another-meeting'});await toEnd();await settle();
  check(await jump.isEnabled(),'another meeting disabled jump');
  await jump.click();await shows(0,'another meeting position was used');
  await release();await toEnd();await settle();
  check(await jump.isEnabled(),'released timeline disabled jump');
  await jump.click();await shows(0,'released position was used');
  results.push('jump uses the previous utterance in gaps and the first one without a usable position');

  await publish(middle(60),true);await shows(60,'playback did not follow an out of view utterance');
  await stays(()=>publish(middle(61),true),'following moved a list whose utterance was visible');
  await shows(61,'next utterance is not visible');
  await stays(()=>publish(middle(10),false),'a paused position moved the list');
  await publish(middle(10),true);await shows(10,'resumed playback did not follow');
  await stays(()=>publish(gap(150),true),'a gap moved the list');
  await publish(middle(180),true);await shows(180,'playback did not follow after a gap');
  results.push('playback follows only while playing and only when the utterance leaves the view');

  const scrolls=async(name,act)=>{
    const before=await scrollTop();await act();
    for(let i=0;i<40&&await scrollTop()===before;i++)await pause();
    check(await scrollTop()!==before,`${name} did not scroll the list`);await rest();
  };
  // 手で動かすと追従を止める。次の再生位置では動かず、再生の開始で再開する。
  const manual=async(name,act,far,next)=>{
    await act();await rest();
    await stays(()=>publish(middle(far),true),`${name} did not stop following`);
    await publish(middle(far),false);await publish(middle(next),true);await shows(next,`starting playback after ${name} did not resume following`);
  };
  const box=await list.boundingBox();
  const wheel=async delta=>{await page.mouse.move(box.x+box.width/2,box.y+box.height/2);await scrolls('wheel',()=>page.mouse.wheel(0,delta));};
  await manual('wheel',()=>wheel(-600),20,30);
  await manual('touch',()=>list.evaluate(el=>{el.dispatchEvent(new Event('touchmove',{bubbles:true}));}),80,90);
  // 右端の 10px がスクロールバー。上端の近くを押すと、つまみより上のトラックになる。
  await manual('scrollbar',()=>scrolls('scrollbar',()=>page.mouse.click(box.x+box.width-5,box.y+20)),130,140);
  await manual('row arrow key',async()=>{await row(140).focus();await page.keyboard.press('ArrowDown');},40,50);
  await manual('row Tab key',async()=>{await row(50).focus();await page.keyboard.press('Tab');},100,110);
  await manual('Home key',async()=>{await row(110).focus();await page.keyboard.press('Home');},150,160);
  await manual('list page key',async()=>{await list.focus();await page.keyboard.press('PageUp');},60,70);
  // ボタンでも再開する。
  await wheel(600);
  await jump.click();await shows(70,'jump after scrolling did not return');
  await publish(middle(200),true);await shows(200,'jump did not resume following');
  results.push('wheel, touch, scrollbar and keyboard moves stop following until jump or the next playback start');

  // 仮想化の位置補正と発言の更新による補正は、手のスクロールではない。
  const viewport=page.viewportSize();
  await page.setViewportSize({width:760,height:viewport.height});await settle();
  await publish(middle(30),true);await shows(30,'height remeasurement stopped following');
  await page.setViewportSize(viewport);await settle();
  await publish(middle(90),true);await shows(90,'width restore stopped following');
  await row(90).getByRole('button',{name:'00:03:01の発言を編集',exact:true}).click();
  const editing=row(90).getByRole('textbox',{name:'00:03:01の発言',exact:true});
  await editing.fill('追従中に直した本文\n二行目\n三行目\n四行目');
  await stays(()=>publish(middle(170),true),'following moved the list while editing');
  check(await editing.evaluate(el=>document.activeElement===el),'following took focus from the editor');
  await editing.press('Control+Enter');await editing.waitFor({state:'hidden'});
  await list.evaluate(()=>document.activeElement?.blur());await settle();
  await publish(middle(171),true);await shows(171,'following did not return after editing or after the saved height correction');
  results.push('height corrections are not manual scrolling and a focused editor holds the list still');

  await row(171).getByRole('button',{name:'00:05:43の話者を変更',exact:true}).click();
  const dialog=page.getByRole('dialog',{name:'00:05:43の話者を変更',exact:true});await dialog.waitFor();
  await stays(()=>publish(middle(20),true),'following moved the list behind the speaker dialog');
  await page.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});
  await list.evaluate(()=>document.activeElement?.blur());
  await publish(middle(21),true);await shows(21,'following did not return after the speaker dialog');
  results.push('speaker assignment holds the list still');

  const search=page.getByRole('searchbox',{name:'発言を検索',exact:true});
  await search.fill('発言1');await settle();
  await stays(()=>publish(middle(2),true),'a filtered out utterance moved the list');
  check(await search.inputValue()==='発言1','following cleared the filter');
  await publish(middle(199),true);await shows(199,'following did not work within the filtered list');
  await search.fill('');
  await release();
  results.push('following never clears filters and stays still for a hidden utterance');
  return results;
}
