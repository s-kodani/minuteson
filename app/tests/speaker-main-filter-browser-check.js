// 話者一覧の発言数と話者での絞り込みは、各発言のメインの話者（先頭）だけで数える。実画面と合成データだけを使う。
async page => {
  const results=[],check=(v,m)=>{if(!v)throw Error(m);};
  await page.evaluate(()=>{
    const f=window.monBrowserFixture,row=(id,text,speakerIds)=>({id,trackId:'microphone',startUs:Number(id.slice(1))*1_000_000,endUs:(Number(id.slice(1))+1)*1_000_000,recognizedText:text,effectiveText:text,attributionState:speakerIds.length>1?'overlap':speakerIds.length?'assigned':'unknown',speakerIds});
    f.setSpeakers([{id:'speaker-a',label:'話者A',displayName:'田中'},{id:'speaker-b',label:'話者B',displayName:'佐藤'},{id:'speaker-c',label:'話者C',displayName:'鈴木'}]);
    // 田中がメイン: s0・s1。佐藤がメイン: s2・s3・s4。鈴木は、ほかの話者としてだけ含まれる。
    f.setUtterances([row('s0','田中だけ',['speaker-a']),row('s1','田中と鈴木',['speaker-a','speaker-c']),row('s2','佐藤と田中',['speaker-b','speaker-a']),row('s3','佐藤だけ',['speaker-b']),row('s4','佐藤と田中と鈴木',['speaker-b','speaker-a','speaker-c']),row('s5','話者なし',[])]);
  });
  await page.getByRole('button',{name:'会議A',exact:true}).click();
  const editor=page.getByRole('region',{name:'文字起こし編集',exact:true});
  const body=editor.getByRole('region',{name:'発言本文',exact:true});
  await body.waitFor();
  const ids=()=>body.locator('[data-utterance-id]').evaluateAll(nodes=>nodes.map(n=>n.getAttribute('data-utterance-id')));
  const shown=async expected=>{await page.waitForFunction(([want])=>{const got=[...document.querySelectorAll('[aria-label="発言本文"] [data-utterance-id]')].map(n=>n.getAttribute('data-utterance-id'));return JSON.stringify(got)===JSON.stringify(want);},[expected]);};
  const counts=async()=>Object.fromEntries(await Promise.all(['田中','佐藤','鈴木'].map(async n=>[n,(await editor.getByRole('button',{name:n+'の発言で絞り込み',exact:true}).innerText()).trim()])));
  await shown(['s0','s1','s2','s3','s4','s5']);
  check(await editor.getByRole('button',{name:/^すべての発言/}).innerText().then(t=>t.replace(/\s+/g,' ').trim()==='すべての発言 6'),'the total changed');
  check(JSON.stringify(await counts())===JSON.stringify({田中:'2発言',佐藤:'3発言',鈴木:'0発言'}),'counts include speakers that are not the main speaker: '+JSON.stringify(await counts()));
  check(await editor.getByRole('button',{name:'話者不明の発言 1',exact:true}).isVisible(),'the unknown count changed');
  results.push('speaker counts use only the main speaker and a speaker who is never main stays listed with 0');
  await editor.getByRole('button',{name:'田中の発言で絞り込み',exact:true}).click();await shown(['s0','s1']);
  await editor.getByRole('button',{name:'佐藤の発言で絞り込み',exact:true}).click();await shown(['s2','s3','s4']);
  await editor.getByRole('button',{name:'鈴木の発言で絞り込み',exact:true}).click();
  await page.getByText('条件に一致する発言はありません。').waitFor();check((await ids()).length===0,'a speaker who is never main still matched rows');
  check(await editor.getByRole('button',{name:'鈴木の発言で絞り込み',exact:true}).getAttribute('aria-pressed')==='true','the 0-count speaker lost its filter state');
  await editor.getByRole('button',{name:'話者不明の発言 1',exact:true}).click();await shown(['s5']);
  await editor.getByRole('button',{name:/^すべての発言/}).click();await shown(['s0','s1','s2','s3','s4','s5']);
  results.push('filtering by a speaker shows only the rows where that speaker is the main speaker; unknown and all are unchanged');
  await editor.getByRole('button',{name:'佐藤の発言で絞り込み',exact:true}).click();
  await page.getByRole('searchbox',{name:'発言を検索',exact:true}).fill('田中');await shown(['s2','s4']);
  await page.getByRole('searchbox',{name:'発言を検索',exact:true}).fill('鈴木');await shown(['s4']);
  results.push('the text search still narrows the main-speaker filter');
  return results;
}
