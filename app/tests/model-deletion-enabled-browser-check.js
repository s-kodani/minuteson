async (page, baseUrl="http://127.0.0.1:1420")=>{
  if(typeof baseUrl!=="string")baseUrl="http://127.0.0.1:1420";
  const results=[];
  const expand = async () => {
    const button = page.locator('.common-operation-progress .progress-disclosure');
    await button.waitFor();
    if (await button.getAttribute('aria-expanded') !== 'true') await button.click();
  };
  const button=()=>page.getByRole("button",{name:/削除確認用の合成モデル.*をローカルから削除/});
  const assertNoAvailabilityRetry=async()=>{if(await page.getByRole("button",{name:"削除できる状態か再確認",exact:true}).count())throw Error("removed availability retry button is still present");};
  // 疑似状態の変化は、実アプリと同じく受付の変化として知らせる。
  const stateChanged=()=>page.evaluate(()=>window.__TAURI_INTERNALS__.invoke("plugin:event|emit",{event:"data-state-changed",payload:null}));
  const boot=async(query="")=>{await page.goto(`${baseUrl}/tests/model-deletion-enabled-browser.html?resident=windows${query}`);await button().waitFor();await page.waitForFunction(()=>!document.querySelector(".deletion-trigger")?.disabled);};
  await boot();
  await button().click();
  await expand(); await page.getByRole("region",{name:"進行中の処理",exact:true}).getByText("モデルの削除対象を確認中",{exact:true}).waitFor();
  await expand(); await page.getByRole("region",{name:"進行中の処理",exact:true}).getByText(/検査の読取り/).waitFor();
  if(!await page.evaluate(()=>window.modelAdmissionFixture.calls.some(c=>c.command==="review_model_body_deletion"&&c.args.packageId==="11111111-1111-4111-8111-111111111111")))throw Error("wrong deletion target");
  results.push("Windows idle model button starts native target review and shows measured inspection bytes in shared progress");
  await page.evaluate(()=>window.modelAdmissionFixture.finishReview());
  await page.getByRole("dialog",{name:"モデルを削除",exact:true}).getByRole("button",{name:"キャンセル",exact:true}).click();
  await page.waitForFunction(()=>!document.querySelector(".deletion-trigger").disabled);
  results.push("cancelling directory confirmation restores the trigger without deleting or restarting");
  await boot();
  await page.evaluate(()=>window.modelAdmissionFixture.failListing=true);
  await stateChanged();
  await page.waitForFunction(()=>document.querySelector(".deletion-trigger").disabled);
  await page.getByText(/削除の状態を確認できません.*合成モデル削除状態の取得失敗/).waitFor();
  await assertNoAvailabilityRetry();
  await page.evaluate(()=>window.modelAdmissionFixture.failListing=false);
  await page.waitForFunction(()=>!document.querySelector(".deletion-trigger").disabled);
  results.push("a failed listing is explained without a retry button and verified polling restores admission automatically");
  await page.evaluate(()=>{window.modelAdmissionFixture.modelOnly=true;window.dataFixture.snapshot={...window.dataFixture.snapshot,revision:window.dataFixture.snapshot.revision+1};});
  const listed=await page.evaluate(()=>window.modelAdmissionFixture.calls.filter(c=>c.command==="get_model_deletion_items").length);
  await stateChanged();
  await page.waitForFunction(listed=>window.modelAdmissionFixture.calls.filter(c=>c.command==="get_model_deletion_items").length>listed,listed);
  await page.waitForFunction(()=>!document.querySelector(".deletion-trigger").disabled);
  await button().click();
  await expand(); await page.getByRole("region",{name:"進行中の処理",exact:true}).getByText("モデルの削除対象を確認中",{exact:true}).waitFor();
  results.push("model support does not depend on meeting deletion response fields");
  await boot();
  await page.evaluate(()=>window.modelAdmissionFixture.refuse=true);
  await button().click();
  await page.waitForFunction(()=>!document.querySelector(".deletion-trigger").disabled);
  if(await page.getByRole("button",{name:"同じ削除操作の結果を確認"}).count())throw Error("definite refusal stranded admission");
  results.push("definite pre-admission refusal cannot leave an unknown running operation");
  await boot();
  await page.evaluate(()=>window.modelAdmissionFixture.loseReply=true);
  await button().click();
  await expand(); await page.getByRole("region",{name:"進行中の処理",exact:true}).getByText("モデルの削除対象を確認中",{exact:true}).waitFor();
  await page.evaluate(()=>window.modelAdmissionFixture.finishReview());
  await page.getByRole("dialog",{name:"モデルを削除",exact:true}).getByRole("button",{name:"キャンセル",exact:true}).click();
  await page.waitForFunction(()=>!document.querySelector(".deletion-trigger").disabled);
  if(!await page.evaluate(()=>window.modelAdmissionFixture.calls.filter(c=>c.command==="review_model_body_deletion").length===1))throw Error("review was automatically replayed");
  results.push("lost review response is reconciled and never auto-replayed");
  await boot("&admission=notice");
  await button().click();
  await expand(); await page.getByRole("region",{name:"進行中の処理",exact:true}).getByText("モデルの削除対象を確認中",{exact:true}).waitFor();
  await page.evaluate(()=>window.modelAdmissionFixture.finishReview());
  await page.getByRole("dialog",{name:"モデルを削除",exact:true}).getByRole("button",{name:"キャンセル",exact:true}).click();
  await page.waitForFunction(()=>!document.querySelector(".deletion-trigger").disabled);
  results.push("notification maintenance does not block the independent model deletion lane");
  for(const reason of ["AI処理中","モデル準備中","録音・音声保存中","保存先切替中"]){
    await page.evaluate(reason=>{window.modelAdmissionFixture.availability={available:false,reason:"録音通知履歴の確認・更新中",reasonCode:"operation_active",deletionAvailable:false,deletionReason:reason,deletionReasonCode:"operation_active"};},reason);
    await stateChanged();
    await page.waitForFunction(()=>document.querySelector(".deletion-trigger").disabled);
    await page.getByText(`${reason}のため削除できません。`,{exact:true}).waitFor();
    await assertNoAvailabilityRetry();
  }
  await page.evaluate(()=>{window.modelAdmissionFixture.availability={available:true,reason:null,reasonCode:null,deletionAvailable:true,deletionReason:null,deletionReasonCode:null};});
  await stateChanged();
  await page.waitForFunction(()=>!document.querySelector(".deletion-trigger").disabled);
  await page.evaluate(()=>{window.modelAdmissionFixture.recordingActive=true;window.modelAdmissionFixture.render();});
  await page.waitForFunction(()=>document.querySelector(".deletion-trigger").disabled);
  await page.getByText("録音・音声保存が完了すると削除できます。",{exact:true}).waitFor();
  results.push("AI, model preparation, recording and exclusive blockers retain their actual reasons");
  await boot();
  await page.evaluate(()=>{window.modelAdmissionFixture.pendingModel=true;});
  await stateChanged();
  const pending=page.getByRole("button",{name:"残りの削除を確認",exact:true});
  await pending.waitFor();
  if(!await button().isDisabled()||!await pending.isEnabled())throw Error("the read-only fence also blocked the model's own confirmed recovery lane");
  const originalViewport=page.viewportSize();
  for(const width of [originalViewport.width,640]){
    await page.setViewportSize({...originalViewport,width});
    const layout=await pending.evaluate(button=>{
      const explanation=button.closest(".model-deletion-pending").querySelector("p").getBoundingClientRect();
      const action=button.getBoundingClientRect();
      return { gap:action.top-explanation.bottom, inset:Math.abs(action.left-explanation.left) };
    });
    if(layout.gap<8||layout.inset>1)throw Error(`pending model description and action are crowded or misaligned at ${width}px`);
  }
  await page.setViewportSize(originalViewport);
  await pending.click();
  await page.waitForFunction(()=>window.modelAdmissionFixture.calls.some(call=>call.command==="review_pending_model_deletion"&&call.args.operationId==="22222222-2222-4222-8222-222222222223"));
  await page.evaluate(()=>window.modelAdmissionFixture.finishReview());
  const recovery=page.getByRole("dialog",{name:"モデルを削除",exact:true});
  await recovery.getByRole("button",{name:"削除",exact:true}).waitFor();
  if(!await recovery.getByRole("button",{name:"削除",exact:true}).isEnabled())throw Error("verified pending confirmation could not proceed");
  await recovery.getByRole("button",{name:"キャンセル",exact:true}).click();
  await page.evaluate(()=>{window.modelAdmissionFixture.reviewAllowed=false;});
  await stateChanged();
  await page.getByText(/別の未完了保守操作を先に確認してください/).waitFor();
  if(await pending.count())throw Error("an unrelated protection still offered the model review");
  results.push("only the verified pending model deletion remains reviewable while ordinary writes are held");
  await boot();
  await page.evaluate(async()=>{
    const f=window.modelAdmissionFixture;
    f.otherProgress=[{id:"analysis",kind:"transcription",state:"running",target:"別会議",label:"文字起こし中",completed:null,total:null},{id:"recovery",kind:"recording_save",state:"running",target:"回復する会議",label:"録音を保存中",completed:null,total:null}];
    f.render();
    await f.change({token:"22222222-2222-4222-8222-222222222222",kind:"deletion",busy:true,phase:"deleting_files",
      deletionPreview:{confirmationId:"33333333-3333-4333-8333-333333333333",operationId:"44444444-4444-4444-8444-444444444444",meetingId:"55555555-5555-4555-8555-555555555555",title:"週次会議",phase:"files",pending:true,executeAllowed:true,resumeReason:null,keepAllowed:false,pathCount:10,processedPaths:7,fileCount:10,missingCount:0,changedCount:0,unregisteredCount:0,bytes:1000,rowCount:1,rowPhaseCommitted:false},
      progress:{stage:"deleting_files",completed:7,total:10,unit:"paths"}});
  });
  const progress=page.locator(".common-operation-progress");
  await expand(); await progress.getByText("週次会議",{exact:true}).waitFor();
  await expand(); await progress.getByText("確認した項目を削除中",{exact:true}).waitFor();
  await expand(); await progress.getByText("7 / 10 項目",{exact:true}).waitFor();
  if(await progress.locator(".operation-progress-percent").count() || await progress.locator("progress").getAttribute("value")!==null || /経過時間/.test(await progress.innerText()))throw Error("deletion invented a global percentage or elapsed time");
  await page.evaluate(()=>window.modelAdmissionFixture.change({phase:"cancelling"}));
  await expand(); await progress.getByText("安全な停止を待機中",{exact:true}).waitFor();
  await page.evaluate(()=>window.modelAdmissionFixture.change({phase:"cancelled",busy:false}));
  await expand(); await progress.getByText("回復する会議",{exact:true}).waitFor();
  results.push("meeting deletion and safe stopping take header priority with target and measured counts until completion");
  return results;
}
