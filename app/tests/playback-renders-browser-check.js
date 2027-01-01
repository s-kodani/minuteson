// 再生位置の更新は操作部だけを描き直し、文字起こしと議事録の画面には伝えない。
async (page,_capturePath)=>{
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  // React の開発用フックで、描き直した部品を数える。子が前回と同じ部分は描き直していない。
  await page.addInitScript(()=>{
    const counts=window.monRenders={};
    const walk=fiber=>{
      const name=fiber.type?.name;
      if(name&&(!fiber.alternate||fiber.flags&1))counts[name]=(counts[name]??0)+1;
      if(!fiber.alternate||fiber.child!==fiber.alternate.child)for(let child=fiber.child;child;child=child.sibling)walk(child);
    };
    window.__REACT_DEVTOOLS_GLOBAL_HOOK__={supportsFiber:true,renderers:new Map(),inject:()=>1,
      onCommitFiberRoot:(_id,root)=>walk(root.current),onScheduleFiberRoot(){},onCommitFiberUnmount(){},onPostCommitFiberRoot(){}};
  });
  await page.reload();
  await page.waitForFunction(()=>!!window.monBrowserFixture);
  const editor=page.getByRole("region",{name:"文字起こし編集",exact:true});
  const dock=page.getByRole("region",{name:"会議の共通音声プレーヤー",exact:true});
  const slider=dock.getByRole("slider",{name:"会議全体の再生位置",exact:true});
  const row=editor.locator('[data-utterance-id="speech-a"]');
  await page.getByRole("button",{name:"会議A",exact:true}).click();
  await row.waitFor();
  // 議事録の画面も一度開き、隠れたまま残る状態にする。
  await page.getByRole("tab",{name:"議事録",exact:true}).click();
  await page.getByRole("region",{name:"議事録",exact:true}).waitFor();
  await page.getByRole("tab",{name:"文字起こし",exact:true}).click();
  await row.getByRole("button",{name:"音声を再生",exact:true}).click();
  await dock.getByRole("button",{name:"一時停止",exact:true}).waitFor();
  await page.waitForTimeout(500);
  await page.evaluate(()=>{for(const name of Object.keys(window.monRenders))delete window.monRenders[name];});
  const position=Number(await slider.inputValue()),label=await dock.locator(".audio-controls span").first().innerText();
  await page.waitForTimeout(1500);
  const counts=await page.evaluate(()=>({...window.monRenders}));
  check(Number(await slider.inputValue())>position+16000,"再生位置が進んでいない");
  check(await dock.locator(".audio-controls span").first().innerText()!==label,"時間の表示が変わらない");
  check((await row.getAttribute("class")).includes("utterance-playing"),"再生中の発言の強調が消えた");
  for(const name of ["TranscriptEditor","MinutesPanel","MeetingAudioProvider","TranscriptScrollRegion"])
    check(!counts[name],`再生中の位置の更新で ${name} を ${counts[name]} 回描き直した`);
  check(counts.PlayerControls>=5,`操作部が位置の更新で描き直されていない (${counts.PlayerControls??0})`);
  results.push("position updates redraw only the player controls");
  await dock.getByRole("button",{name:"一時停止",exact:true}).click();
  await dock.getByRole("button",{name:"再生",exact:true}).waitFor();
  await page.waitForFunction(()=>!document.querySelector('[data-utterance-id="speech-a"]').classList.contains("utterance-playing"));
  check(await page.evaluate(()=>window.monRenders.TranscriptEditor>0),"一時停止が文字起こしへ伝わらない");
  results.push("pausing still reaches the transcript and removes the emphasis");
  return {passed:results.length,results};
}
