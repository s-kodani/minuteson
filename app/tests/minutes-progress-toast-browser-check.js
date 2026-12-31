// Held synthetic generation admission, no real model or recording.
async (page,capturePath)=>{
  const check=(ok,message)=>{if(!ok)throw Error(message);};
  await page.goto("http://127.0.0.1:1420/?empty=1");
  await page.getByRole("button",{name:"議事録UI確認",exact:true}).click();
  await page.getByRole("tab",{name:"議事録",exact:true}).click();
  const button=page.getByRole("button",{name:"議事録を生成",exact:true});await button.waitFor();
  await page.evaluate(()=>{window.__mon.startMode="held";window.__mon.pref.payload.standard.modelPath="/synthetic/global.gguf";window.__mon.emitPlain("model-profile-changed");});
  await page.evaluate(()=>document.fonts.ready);
  const header=page.locator(".meeting-detail-status"),title=page.locator(".topbar-title"),height=await title.evaluate(e=>e.getBoundingClientRect().height);
  await button.click();
  await page.waitForFunction(()=>document.querySelector('.minutes-card button[aria-label="議事録を生成"]')?.disabled || [...document.querySelectorAll('.minutes-card button')].some(b=>b.textContent==="議事録を生成" && b.disabled));
  check(await page.locator('.toast-host .toast-body p').filter({hasText:/操作を実行中|編集の保存を確認中/}).count()===0,"routine operation progress toast remains");
  check(!(await header.innerText()).includes("操作を実行中"),"busy text still appears in the title area");
  check(Math.abs(await title.evaluate(e=>e.getBoundingClientRect().height)-height)<1,"generation changed title row height");
  check(await header.locator(".operation-progress").count()===0,"operation progress is inside the title area");
  check(await button.isDisabled(),"generation admission allowed duplicate submission");
  const common=page.getByRole("region",{name:"進行中の処理",exact:true});
  await common.getByText("議事録生成 · 開始準備中",{exact:true}).waitFor();
  await common.locator('.progress-disclosure[aria-expanded="false"]').waitFor();
  const ring=common.locator('.progress-ring');
  check(await ring.getAttribute("data-spinning")==="true" && await ring.getAttribute("data-value")===null,"pending minutes preparation shows a dash instead of a spinner");
  check(await ring.locator(".progress-ring-arc").count()===1,"pending minutes preparation has no progress ring arc");
  check(await ring.locator("svg").evaluate(e=>getComputedStyle(e).animationName)==="progress-ring-spin","pending minutes preparation ring does not rotate");
  await page.evaluate(async()=>{const {toasts}=await import("/src/toast.tsx");toasts.show({key:"progress-align",level:"info",message:"位置の確認"});});
  const card=page.locator(".toast-host .toast-card").filter({hasText:"位置の確認"});await card.waitFor();
  await page.waitForFunction(()=>{const c=[...document.querySelectorAll(".toast-host .toast-card")].find(e=>e.textContent.includes("位置の確認"));return c&&c.closest("[data-sonner-toast]")?.dataset.mounted==="true";});
  const edges=await card.evaluate(e=>({toast:e.getBoundingClientRect().right,progress:document.querySelector(".common-operation-progress").getBoundingClientRect().right}));
  check(Math.abs(edges.toast-edges.progress)<=1,`notification right edge is not aligned with the progress panel: ${JSON.stringify(edges)}`);
  await page.screenshot({path:capturePath("minutes-progress-toast.png")});
  await page.evaluate(()=>window.__mon.startRelease());
  await page.waitForFunction(()=>!document.querySelector(".meeting-detail-status")?.innerText.includes("操作を実行中"));
  // 生成の進み具合だけの通知は、議事録の欄と進行中の処理を、読み直さずに更新する。
  await page.evaluate(()=>{const data=window.__mon;data.trackMinutesJobs=true;Object.assign(data.jobs.at(-1),{state:"running",completedUnits:0,totalUnits:3});data.emitPlain("analysis-job-changed",structuredClone(data.jobs.at(-1)));});
  const status=page.locator(".minutes-generation-status"),row=count=>common.getByText(`議事録生成 · 解析中 ${count}`).first().waitFor({state:"attached"});
  await status.filter({hasText:"0 / 3"}).waitFor();await row("0 / 3");
  await page.clock.pauseAt(new Date(await page.evaluate(()=>Date.now())+1000));
  await page.evaluate(()=>{const bridge=window.__TAURI_INTERNALS__,invoke=bridge.invoke.bind(bridge);window.monJobReads=[];
    bridge.invoke=(command,args)=>{if(["get_analysis_notification_jobs","get_analysis_jobs","get_ready_analysis_flows"].includes(command))window.monJobReads.push(command);return invoke(command,args);};
    const job=window.__mon.jobs.at(-1);job.completedUnits=2;job.updatedAt++;window.__mon.emitPlain("analysis-job-progress",structuredClone(job));});
  await status.filter({hasText:"2 / 3"}).waitFor();await row("2 / 3");
  const jobReads=await page.evaluate(()=>window.monJobReads);
  check(jobReads.length===0,`a progress event reread ${jobReads.join(",")}`);
  return {passed:3,results:["minutes progress events update both displays without rereading","generation admission stays quiet without changing title typography or enabling duplicate submission","pending minutes preparation collapses after five seconds with a rotating ring and no dash"]};
}
