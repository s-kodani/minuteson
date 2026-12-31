// 会議を開いたときや解析の状態が変わったとき、文字起こしの全文は内容が変わった場合だけ読み直す。
async page => {
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  const editor=page.getByRole("region",{name:"文字起こし編集",exact:true});
  const count=command=>page.evaluate(command=>window.monBrowserFixture.calls.filter(call=>call.command===command).length,command);
  const reads=()=>count("get_current_analysis");
  const settle=async()=>{for(let i=0;i<5;i++){await page.clock.runFor(200);await page.waitForTimeout(20);}};
  const back=()=>page.getByRole("button",{name:"前の画面へ戻る",exact:true}).click();
  // 完了済みの解析の流れがある会議。開いた直後の状態の読み取りは、毎回「完了した結果」を見る。
  const seed=()=>page.evaluate(()=>{
    const f=window.monBrowserFixture;
    f.seedRegeneration();
    f.analysisFlow.diarizationJob={state:"succeeded",outputAnalysisId:f.currentId};
  });
  // 別の処理が新しい文字起こしを公開する。versionEvent なら版の変更の通知も届く。
  const publish=(text,versionEvent)=>page.evaluate(async([text,versionEvent])=>{
    const f=window.monBrowserFixture,id="published-"+text;
    const base=await window.__TAURI_INTERNALS__.invoke("get_current_analysis",{meetingId:"meeting-0"});
    f.calls.pop();
    delete base.speakerColorKeys;
    f.candidate={...base,id,contentHash:"9".repeat(64),utterances:base.utterances.map(row=>({...row,effectiveText:text}))};
    f.currentId=id;f.draft=null;
    f.analysisFlow={...f.analysisFlow,id:crypto.randomUUID(),lockVersion:f.analysisFlow.lockVersion+1,
      diarizationJob:{state:"succeeded",outputAnalysisId:id}};
    if(versionEvent)await f.emitTranscriptChange();
    await f.emitTranscriptChange("analysis-flow-changed",{});
  },[text,versionEvent]);

  await seed();
  await page.getByRole("button",{name:"会議A",exact:true}).click();
  await editor.getByText("はい、確認します。",{exact:true}).waitFor();
  await page.waitForFunction(()=>window.monBrowserFixture.calls.some(c=>c.command==="get_analysis_flow"));
  await settle();
  check(await reads()===1,`会議を開いたときの全文の読み取りが1回ではない (${await reads()})`);
  check(await count("get_transcript_draft")===1,`会議を開いたときの下書きの読み取りが1回ではない (${await count("get_transcript_draft")})`);
  results.push("opening a meeting with a finished analysis reads the whole transcript once");

  // 流れの通知だけの公開（再生成の反映）。
  await publish("反映された本文",false);
  await editor.getByText("反映された本文",{exact:true}).first().waitFor();
  await settle();
  check(await reads()===2,`公開の反映で全文を ${await reads()-1} 回読んだ`);
  results.push("a publication announced by the flow alone is reflected with one read");

  // 版の変更と流れの両方が届く完了。
  await publish("完了した本文",true);
  await editor.getByText("完了した本文",{exact:true}).first().waitFor();
  await settle();
  check(await reads()===3,`完了の通知で全文を ${await reads()-2} 回読んだ`);
  results.push("completion announced by both events reads the whole transcript once");

  // 編集中は読み直さず、入力を保つ。編集をやめたら反映する。
  await editor.getByRole("button",{name:"00:00:00の発言を編集",exact:true}).click();
  const input=editor.getByRole("textbox",{name:"00:00:00の発言",exact:true});
  await input.fill("入力中の本文");
  await publish("裏で反映された本文",false);
  await settle();
  check(await input.inputValue()==="入力中の本文","編集中の入力が失われた");
  check(await reads()===3,"編集中に全文を読み直した");
  await input.locator("xpath=ancestor::article").getByRole("button",{name:"キャンセル",exact:true}).click();
  await editor.getByText("裏で反映された本文",{exact:true}).first().waitFor();
  check(await reads()===4,`編集をやめた後に全文を ${await reads()-3} 回読んだ`);
  results.push("an unfinished edit is kept and the newer result appears once after it ends");

  // 最初の読み込みの途中で、新しい結果が公開される。
  await back();
  await page.getByRole("button",{name:"会議A",exact:true}).waitFor();
  await seed();
  await page.evaluate(()=>{window.monBrowserFixture.calls.length=0;window.monBrowserFixture.holdAnalysisRead=true;});
  await page.getByRole("button",{name:"会議A",exact:true}).click();
  await page.waitForFunction(()=>window.monBrowserFixture.releaseAnalysisRead&&window.monBrowserFixture.calls.some(c=>c.command==="get_analysis_flow"));
  await settle();
  await page.evaluate(()=>{window.monBrowserFixture.holdAnalysisRead=false;window.monOldRead=window.monBrowserFixture.releaseAnalysisRead;});
  await publish("読み込み中に公開された本文",false);
  await settle();
  await page.evaluate(()=>window.monOldRead());
  await editor.getByText("読み込み中に公開された本文",{exact:true}).first().waitFor();
  await settle();
  check(await reads()===2,`読み込み中の公開で全文を ${await reads()} 回読んだ`);
  results.push("a result published while the first read is still running is not lost");

  // 自動統合の後は受け取った結果を使い、一覧は戻ったときに1回読む。
  await back();
  await page.getByRole("button",{name:"会議B",exact:true}).waitFor();
  await page.evaluate(()=>{
    const row=(id,startUs,text)=>({id,trackId:"microphone",startUs,endUs:startUs+1_000_000,recognizedText:text,effectiveText:text,speakerIds:["speaker-a"],attributionState:"assigned"});
    const f=window.monBrowserFixture;
    f.currentId="analysis";f.draft=null;
    f.setUtterances([row("part-a",0,"本日は"),row("part-b",1_000_000,"点検日です。")]);
    f.seedRegeneration();
    f.analysisFlow.diarizationJob={state:"succeeded",outputAnalysisId:"analysis"};
  });
  await settle();
  await page.evaluate(()=>{window.monBrowserFixture.calls.length=0;});
  await page.getByRole("button",{name:"会議A",exact:true}).click();
  await editor.getByText("本日は点検日です。",{exact:true}).waitFor();
  await settle();
  check(await count("consolidate_transcript")===1,"自動統合が1回ではない");
  check(await reads()===1,`自動統合の後に全文を読み直した (${await reads()})`);
  check(await count("list_meetings")===0,`表示していない会議一覧を読み直した (${await count("list_meetings")})`);
  await back();
  await page.getByRole("button",{name:"会議B",exact:true}).waitFor();
  await settle();
  check(await count("list_meetings")===1,`一覧へ戻ったときの読み直しが1回ではない (${await count("list_meetings")})`);
  results.push("automatic consolidation reuses its reply and rereads the list once on return");

  return {passed:results.length,results};
}
