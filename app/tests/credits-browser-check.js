async(page)=>{
  const check=(value,message)=>{if(!value)throw Error(message);},results=[];
  await page.getByRole("navigation",{name:"メインナビゲーション"}).getByRole("button",{name:"設定",exact:true}).click();
  const trigger=page.getByRole("button",{name:"クレジット",exact:true});
  await trigger.scrollIntoViewIfNeeded();
  const footer=page.getByRole("group",{name:"アプリ情報",exact:true});
  check(JSON.stringify(await footer.getByRole("button").allTextContents())===JSON.stringify(["クレジット","免責事項","このアプリについて"]),"footer link order incorrect");
  check(await page.evaluate(()=>window.creditsFixture.about.calls.length===0),"app metadata loaded before opening");
  check(await page.evaluate(()=>window.creditsFixture.calls===0),"credits loaded before opening");
  await trigger.click();
  const modal=page.getByRole("dialog",{name:"クレジット",exact:true});
  await modal.getByRole("alert").waitFor();
  check((await modal.innerText()).includes("合成クレジット読込エラー"),"failure missing inside modal");
  await page.evaluate(()=>{window.creditsFixture.fail=false;});
  await modal.getByRole("button",{name:"再試行",exact:true}).click();
  await modal.getByRole("heading",{name:"AIモデル",exact:true}).waitFor();
  await modal.getByText("React",{exact:true}).waitFor();
  await modal.getByText("Qwen3-4B",{exact:true}).waitFor();
  check(await page.evaluate(()=>window.creditsFixture.calls===2),"retry count incorrect");
  results.push("settings link loads lazily; native errors and explicit retry stay inside credits modal");
  // 3つの区分（主要な利用技術は依存ライブラリに含める）とも一覧は最初から見え、折りたたむのは項目ごとの出典と通知の本文だけ。
  const sections=["AIモデル","依存ライブラリ","ライセンス・通知文"];
  check(JSON.stringify(await modal.getByRole("heading",{level:3}).allTextContents())===JSON.stringify(sections),"credit sections incorrect");
  const dependencies=modal.getByRole("region",{name:"依存ライブラリ",exact:true});
  check(await modal.getByText(/ライブラリ一覧/).count()===0,"dependency list is still collapsed behind a summary");
  check(await dependencies.locator(":scope > details").count()===0,"dependency list is wrapped in a collapsible");
  check(await modal.getByText("主要な利用技術").count()===0,"technologies section still exists");
  // 主要な利用技術は依存ライブラリへ名前順に混ぜる。同じ名前と版（React）は1つ、依存ライブラリにない llama.cpp は追加される。
  const names=await dependencies.locator(".credits-entry-heading > strong").allTextContents();
  check(names.length===82&&new Set(names).size===82,"dependency list is not merged without duplicates");
  check(names[0]==="React"&&names[1]==="dependency-0"&&names.at(-1)==="llama.cpp",`dependency order incorrect: ${names.slice(0,2)},${names.at(-1)}`);
  await modal.getByText("dependency-0",{exact:true}).waitFor();
  check(await modal.getByText("dependency-0",{exact:true}).isVisible(),"first dependency hidden until opened");
  await modal.getByText("dependency-79",{exact:true}).scrollIntoViewIfNeeded();
  check(await modal.getByText("dependency-79",{exact:true}).isVisible(),"last dependency hidden until opened");
  for(const name of sections.slice(0,2)){
    const section=modal.getByRole("region",{name,exact:true});
    const items=section.locator(".credits-list > li");
    check(await items.first().isVisible(),`${name} list hidden`);
    const sources=section.locator(".credits-sources");
    const source=sources.first().locator("li");
    check(await sources.count()===await items.count(),`${name} entries lack a source disclosure`);
    check(await sources.first().evaluate(element=>!element.open)&&!await source.isVisible(),`${name} source is not collapsed`);
    await sources.first().locator("summary").scrollIntoViewIfNeeded();
    await sources.first().locator("summary").click();
    check(await source.isVisible()&&(await source.innerText()).startsWith("https://example.test/"),`${name} source cannot be opened`);
  }
  const noticeSection=modal.getByRole("region",{name:sections[2],exact:true});
  check(await noticeSection.locator(".credits-notice").first().isVisible(),"notice list hidden");
  check(await noticeSection.locator(".credits-notice pre").count()===0,"notice body is not collapsed");
  // 区分の間で見た目をそろえる：項目の余白、見出しからの間隔、出典と通知タイトルの色、通知タイトルの太さ・大きさ。
  const style=await modal.evaluate(root=>{
    const px=value=>Math.round(parseFloat(value)*10)/10,rect=element=>element.getBoundingClientRect();
    return [...root.querySelectorAll(".credits-content > section")].map(section=>{
      const heading=section.querySelector("h3"),description=section.querySelector(".credits-description");
      const name=section.querySelector(".credits-entry-heading, .credits-notice > summary"),item=name.closest("li, .credits-notice");
      const title=name.querySelector("strong")??name,computed=getComputedStyle(title),itemStyle=getComputedStyle(item);
      return {padding:[px(itemStyle.paddingTop),px(itemStyle.paddingBottom)],
        gapToDescription:description?Math.round(rect(description).top-rect(heading).bottom):null,
        // 見出しまたは説明文から最初の項目名の上端まで（項目の上余白を含む）。
        gapToFirstName:Math.round(rect(name).top-rect(description??heading).bottom),
        name:{weight:computed.fontWeight,size:computed.fontSize,color:computed.color},
        summaryColors:[...section.querySelectorAll("summary")].map(element=>getComputedStyle(element).color)};
    });
  });
  check(style.length===3,"section styles missing");
  check(style.every(section=>section.padding[0]===12&&section.padding[1]===12),"item padding differs between sections");
  check(style.every(section=>section.gapToDescription===null||section.gapToDescription===12),"description is not 12px below the heading");
  check(style.every(section=>section.gapToFirstName===12),"first item is not 12px below the heading or description in every section");
  check(new Set(style.map(section=>JSON.stringify(section.name))).size===1,"item and notice titles differ in weight, size or color");
  check(new Set(style.flatMap(section=>section.summaryColors)).size===1,"disclosure summaries differ in color");
  const summary=modal.getByText("依存ライブラリの通知文",{exact:true});
  await summary.scrollIntoViewIfNeeded();await summary.click();
  const notice=modal.locator(".credits-notice pre");
  await notice.waitFor();
  await notice.evaluate(element=>{element.scrollTop=element.scrollHeight;});
  check((await notice.innerText()).includes("<script>window.creditMarkupExecuted=true</script>"),"notice not preserved exactly");
  check(await page.evaluate(()=>!window.creditMarkupExecuted),"notice executed markup");
  check(await notice.evaluate(element=>element.scrollTop>0),"long notice cannot scroll");
  results.push("versions, licenses, models, dependencies and long notices remain readable without interpreting markup");
  await page.keyboard.press("Escape");await modal.waitFor({state:"hidden"});
  check(await trigger.evaluate(element=>element===document.activeElement),"focus did not return to credits link");
  await trigger.click();await modal.waitFor();
  check(await page.evaluate(()=>window.creditsFixture.calls===2),"reopening reloaded static credits unnecessarily");
  await modal.getByRole("button",{name:"クレジットを閉じる",exact:true}).click();
  await modal.waitFor({state:"hidden"});
  results.push("Escape and close button dismiss; focus returns to settings link and reopening reuses loaded credits");

  const disclaimerTrigger=footer.getByRole("button",{name:"免責事項",exact:true});
  const disclaimer=page.getByRole("dialog",{name:"免責事項",exact:true});
  await disclaimerTrigger.click();await disclaimer.waitFor();
  check(JSON.stringify(await disclaimer.getByRole("heading",{level:3}).allTextContents())===JSON.stringify(["AIの出力","録音と権利への配慮","データの保全","無保証・責任の制限"]),"disclaimer sections missing");
  check((await disclaimer.innerText()).includes("ライセンス原文に従います"),"license priority missing");
  check(await page.evaluate(()=>window.creditsFixture.about.calls.length===0&&window.creditsFixture.calls===2),"disclaimer fetched unrelated resources");
  await page.keyboard.press("Tab");
  check(await disclaimer.evaluate(element=>element.contains(document.activeElement)),"Tab escaped disclaimer");
  await page.keyboard.press("Escape");await disclaimer.waitFor({state:"hidden"});
  check(await disclaimerTrigger.evaluate(element=>element===document.activeElement),"disclaimer did not restore focus");
  results.push("disclaimer contains four sections, needs no native reads, traps focus and restores its own opener");

  const aboutTrigger=footer.getByRole("button",{name:"このアプリについて",exact:true});
  const about=page.getByRole("dialog",{name:"このアプリについて",exact:true});
  await page.evaluate(()=>{window.creditsFixture.about.hold=true;});
  await aboutTrigger.click();await about.getByText("アプリ情報を読み込んでいます。",{exact:true}).waitFor();
  await page.waitForFunction(()=>window.creditsFixture.about.pending.length===2);
  await page.keyboard.press("Escape");await about.waitFor({state:"hidden"});
  check(await aboutTrigger.evaluate(element=>element===document.activeElement),"loading about did not restore focus");
  await aboutTrigger.click();await about.getByText("アプリ情報を読み込んでいます。",{exact:true}).waitFor();
  check(await page.evaluate(()=>window.creditsFixture.about.calls.length===2),"reopening duplicated pending metadata requests");
  await page.evaluate(()=>{const about=window.creditsFixture.about;about.hold=false;about.pending.splice(0).forEach(resolve=>resolve());});
  await about.getByRole("alert").waitFor();
  check((await about.innerText()).includes("合成アプリ情報読込エラー"),"metadata failure missing inside about");
  await about.getByText("MIT License",{exact:true}).waitFor();
  await page.evaluate(()=>{window.creditsFixture.about.fail=false;});
  await about.getByRole("button",{name:"再試行",exact:true}).click();
  await about.getByText("MinutesOn QA",{exact:true}).waitFor();
  await about.getByText("9.8.7-preview.2",{exact:true}).waitFor();
  await about.getByText("s-kodani",{exact:true}).waitFor();
  await about.getByText("Copyright (c) 2026 s-kodani",{exact:true}).waitFor();
  check(await page.evaluate(()=>window.creditsFixture.about.calls.length===4),"metadata retry count incorrect");
  await about.getByRole("button",{name:"このアプリについてを閉じる",exact:true}).click();await about.waitFor({state:"hidden"});
  check(await aboutTrigger.evaluate(element=>element===document.activeElement),"about close button did not restore focus");
  await aboutTrigger.click();await about.getByText("9.8.7-preview.2",{exact:true}).waitFor();
  check(await page.evaluate(()=>window.creditsFixture.about.calls.length===4),"reopening did not reuse app metadata");
  await page.mouse.click(4,4);await about.waitFor({state:"hidden"});
  check(await aboutTrigger.evaluate(element=>element===document.activeElement),"backdrop dismissal did not restore focus");
  results.push("about metadata loads lazily, stays dismissible while pending, retries errors, reflects QA name and runtime version, and caches successful reads");

  for(const theme of ["light","dark"]){
    await page.emulateMedia({colorScheme:theme});
    await page.waitForFunction(theme=>document.documentElement.dataset.theme===theme,theme);
    for(const size of [{width:1280,height:820},{width:960,height:640},{width:390,height:600}]){
      await page.setViewportSize(size);await aboutTrigger.scrollIntoViewIfNeeded();
      check(await footer.evaluate(element=>{
        const rect=element.getBoundingClientRect(),buttons=[...element.querySelectorAll("button")].map(button=>button.getBoundingClientRect());
        return buttons.every(button=>button.left>=rect.left&&button.right<=rect.right+1&&button.bottom<=innerHeight)&&document.documentElement.scrollWidth<=innerWidth;
      }),`footer overflow at ${theme}/${size.width}`);
      if(size.width>=960)check(await footer.evaluate(element=>new Set([...element.querySelectorAll("button")].map(button=>Math.round(button.getBoundingClientRect().top))).size===1),"desktop footer links are not in one row");
      const capture=theme==="light"&&size.width===1280||theme==="dark"&&size.width===960;
      if(capture){await aboutTrigger.evaluate(element=>element.blur());await page.screenshot({path:`output/playwright/settings-footer-${theme}.png`});}
      for(const [opener,dialog,label] of [[disclaimerTrigger,disclaimer,"免責事項"],[aboutTrigger,about,"このアプリについて"]]){
        await opener.click();await dialog.waitFor();
        check(await dialog.evaluate(element=>{const rect=element.getBoundingClientRect();return rect.left>=0&&rect.right<=innerWidth&&rect.top>=0&&rect.bottom<=innerHeight&&element.scrollWidth<=element.clientWidth+1;}),`${label} overflow at ${theme}/${size.width}`);
        await dialog.getByRole("button",{name:`${label}を閉じる`,exact:true}).waitFor();
        if(capture)await page.screenshot({path:`output/playwright/settings-${label==="免責事項"?"disclaimer":"about"}-${theme}.png`});
        await dialog.evaluate(element=>{element.scrollTop=element.scrollHeight;});
        await dialog.locator(".common-modal-body p").last().scrollIntoViewIfNeeded();
        check(await dialog.locator(".common-modal-body p").last().isVisible(),`${label} bottom content inaccessible`);
        await page.keyboard.press("Escape");await dialog.waitFor({state:"hidden"});
      }
    }
  }
  results.push("footer and both modals fit light/dark themes at 1280, 960 and 390px, with scrolling and dismiss controls accessible");
  return results;
}
