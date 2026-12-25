// Only synthetic IPC (the fixture's tag backend follows the Rust rules); no real meetings.
async (page,capturePath,detailUI)=>{
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  const titles=["定例会議（週次）","新製品の企画レビュー","採用面接の振り返り","顧客A 要件ヒアリング","月次の経営報告","社内勉強会","障害対応の振り返り"];
  const seed={"meeting-0":["定例","プロジェクトA"],"meeting-1":["プロジェクトA"],"meeting-2":["採用"],"meeting-3":["顧客A","ヒアリング"],"meeting-4":["定例","経営","QBR"]};
  await page.getByRole("button",{name:"会議A",exact:true}).waitFor();
  await page.evaluate(([titles,seed])=>{window.monBrowserFixture.seedMeetings(titles);window.monBrowserFixture.tags.seed(seed);},[titles,seed]);
  const reload=async()=>{await detailUI.returnToWindow();await page.locator(".meeting-table tbody tr").nth(titles.length-1).waitFor();};
  await reload();
  const rows=()=>page.locator(".meeting-table tbody tr");
  const row=title=>rows().filter({has:page.locator(".meeting-name").filter({hasText:title})});
  const chips=()=>page.locator(".tag-filter-chip");
  const chip=name=>chips().filter({hasText:name}).first();
  const shown=()=>rows().locator(".meeting-name").allInnerTexts();
  const names=async locator=>(await locator.locator(".tag-chip").allInnerTexts()).map(text=>text.trim());
  const search=page.getByRole("searchbox",{name:"会議名を検索",exact:true});

  // 一覧：会議名の下のタグと、上のタグの帯（名前順・件数つき）。
  check(JSON.stringify(await names(row("定例会議")))===JSON.stringify(["プロジェクトA","定例"]),"row tags are missing or not in Japanese dictionary order");
  check(await row("障害対応").locator(".tag-list").count()===0,"a meeting without tags must not show an empty tag list");
  check(await row("定例会議").getByRole("list",{name:"タグ",exact:true}).count()===1,"row tag list has no accessible name");
  const band=(await chips().allInnerTexts()).map(text=>text.replace(/\s*\d+$/,"").trim());
  check(JSON.stringify(band)===JSON.stringify(["QBR","ヒアリング","プロジェクトA","経営","顧客A","採用","定例"]),"filter band is not the used tags in Japanese dictionary order: "+band);
  check(await chip("定例").innerText().then(text=>/2$/.test(text.trim())),"filter chip lacks its meeting count");
  check(await page.locator(".tag-filter-summary").innerText()==="","summary shown with no selection");
  check(await page.getByRole("button",{name:"選択をすべて外す",exact:true}).count()===0,"clear button shown with no selection");
  results.push("list shows tags under names and a name-ordered band of used tags with counts");

  // 絞り込み：トグル・OR・検索との組み合わせ・解除。
  await chip("定例").click();
  check(await chip("定例").getAttribute("aria-pressed")==="true","chip is not pressed");
  check((await shown()).join()==="定例会議（週次）,月次の経営報告","single tag filter mismatch: "+await shown());
  check((await page.locator(".tag-filter-summary").innerText()).includes("「定例」のどれかが付いた会議を表示しています（2件）"),"summary text mismatch");
  await chip("採用").click();
  check((await shown()).join()==="定例会議（週次）,採用面接の振り返り,月次の経営報告","OR filter mismatch: "+await shown());
  await search.fill("経営");
  check((await shown()).join()==="月次の経営報告","tag filter and name search are not combined");
  await search.fill("");
  await chip("定例").click();
  check(await chip("定例").getAttribute("aria-pressed")==="false"&&(await shown()).join()==="採用面接の振り返り","second press must remove the tag from the filter");
  await search.fill("定例");
  check(await page.locator(".empty-meetings").innerText()==="条件に合う会議はありません。","empty result message missing");
  await search.fill("");
  await page.getByRole("button",{name:"選択をすべて外す",exact:true}).click();
  check((await shown()).length===titles.length&&await chips().evaluateAll(list=>list.every(item=>item.getAttribute("aria-pressed")==="false")),"clear all did not restore the list");
  results.push("band filters by toggling, ORs several tags, combines with the name search and clears");

  // 行の操作メニュー → タグを編集。
  const trigger=title=>row(title).getByRole("button",{name:/の操作$/});
  await trigger("障害対応").click();
  await page.getByRole("menuitem",{name:"タグを編集",exact:true}).click();
  const dialog=page.getByRole("dialog",{name:"タグを編集",exact:true});
  await dialog.waitFor();
  const input=dialog.getByLabel("名前を入力して付ける");
  const pickable=(await dialog.locator(".tag-choice").allInnerTexts()).map(text=>text.trim());
  check(JSON.stringify(pickable)===JSON.stringify(["QBR","ヒアリング","プロジェクトA","経営","顧客A","採用","定例"]),"existing tag choices are not in Japanese dictionary order: "+pickable);
  check(await input.evaluate(element=>element===document.activeElement),"tag editor must focus the name field");
  await input.fill("ｑｂｒ");
  check((await dialog.locator(".tag-help-text").innerText()).includes("既存のタグ「QBR」を付けます"),"same-name hint missing");
  await input.press("Enter");
  await dialog.locator(".tag-chip").filter({hasText:"QBR"}).waitFor();
  check((await names(row("障害対応"))).join()==="QBR"&&await chip("QBR").innerText().then(text=>/2$/.test(text.trim())),"full-width input must attach the existing QBR tag");
  await input.fill("新しい種類");
  check((await dialog.locator(".tag-help-text").innerText()).includes("新しいタグ「新しい種類」を登録して付けます"),"new-name hint missing");
  await input.press("Enter");
  await dialog.locator(".tag-chip").filter({hasText:"新しい種類"}).waitFor();
  check(await chips().filter({hasText:"新しい種類"}).count()===1,"new tag is not offered in the band");
  await input.fill("あいうえおかきくけこさしすせそたちつてとな");
  check(await dialog.locator(".tag-error").innerText()==="タグ名は20文字以内で入力してください。"&&await input.getAttribute("aria-invalid")==="true","over-length name must show its reason");
  await input.press("Enter");
  check((await names(dialog)).length===2,"over-length name was attached");
  await input.fill("　 qbr ");
  await input.press("Enter");
  check((await dialog.locator(".tag-error").innerText()).includes("すでに付いています"),"already attached tag must explain");
  await input.fill("");
  await dialog.getByRole("button",{name:"定例",exact:true}).click();
  await dialog.locator(".tag-chip").filter({hasText:"定例"}).waitFor();
  check(await dialog.getByRole("button",{name:"定例",exact:true}).count()===0,"attached tag still offered as a choice");
  await page.evaluate(()=>{window.monBrowserFixture.tags.failure="模擬の保存失敗";});
  await dialog.getByRole("button",{name:"採用",exact:true}).click();
  await dialog.locator(".tag-error").filter({hasText:"模擬の保存失敗"}).waitFor();
  check(await dialog.getByRole("button",{name:"採用",exact:true}).count()===1,"failed save must keep the choice available");
  await page.evaluate(()=>{window.monBrowserFixture.tags.failure="";});
  await dialog.getByRole("button",{name:"タグ「新しい種類」を外す",exact:true}).click();
  await dialog.locator(".tag-chip").filter({hasText:"新しい種類"}).waitFor({state:"detached"});
  check(await chips().filter({hasText:"新しい種類"}).count()===0,"a tag no meeting uses must disappear from the band");
  await page.keyboard.press("Escape");
  await dialog.waitFor({state:"hidden"});
  check(await page.evaluate(()=>document.activeElement?.getAttribute("aria-label"))==="障害対応の振り返りの操作","focus must return to the row menu button");
  results.push("row menu edits tags: attach, same-name merge, new tag, length and duplicate reasons, save failure, remove, vanishing tag and focus return");

  // 絞り込み中のタグが使われなくなったら、選択からも外れる。
  await chip("採用").click();
  check((await shown()).join()==="採用面接の振り返り","setup for vanishing selection");
  await trigger("採用面接").click();
  await page.getByRole("menuitem",{name:"タグを編集",exact:true}).click();
  await dialog.getByRole("button",{name:"タグ「採用」を外す",exact:true}).click();
  await dialog.locator(".tag-chip").filter({hasText:"採用"}).waitFor({state:"detached"});
  await page.keyboard.press("Escape");
  await dialog.waitFor({state:"hidden"});
  check((await shown()).length===titles.length&&await chips().filter({hasText:"採用"}).count()===0,"selection of a vanished tag must be dropped");
  results.push("removing the last use of a selected tag drops it from the band and the filter");

  // 会議詳細：作成日時の右に、タグ・「×」・「＋」。
  await page.locator(".meeting-name").filter({hasText:"定例会議"}).click();
  await page.locator(".topbar-title h1").waitFor();
  const meta=page.locator(".meeting-detail-meta");
  check(/\d+年\d+月\d+日 \d{2}:\d{2}/.test(await meta.locator("time").innerText()),"detail created-at line missing");
  const heading=await meta.locator("time").boundingBox(),inline=await meta.locator(".meeting-tags-inline").boundingBox();
  check(inline.x>=heading.x+heading.width-1&&Math.abs((inline.y+inline.height/2)-(heading.y+heading.height/2))<heading.height,"tags are not to the right of the created-at text");
  check((await names(meta)).join()==="プロジェクトA,定例","detail tags mismatch");
  // The tag + button's hit area reaches 8px past it; the meta row must still fit without scrolling.
  check(await page.locator(".meeting-detail-status").evaluate(el=>el.scrollHeight<=el.clientHeight),"detail tag row scrolls");
  const add=page.getByRole("button",{name:"タグを追加",exact:true});
  await add.click();
  const popover=page.getByRole("dialog",{name:"タグを追加",exact:true});
  await popover.waitFor();
  check(await popover.getByLabel("名前を入力して付ける").evaluate(element=>element===document.activeElement),"popover must focus the name field");
  check(await add.getAttribute("aria-expanded")==="true","plus button lacks expanded state");
  check(await popover.getByRole("button",{name:"定例",exact:true}).count()===0&&await popover.getByRole("button",{name:"経営",exact:true}).count()===1,"popover must offer only unattached existing tags");
  await popover.getByRole("button",{name:"経営",exact:true}).click();
  await meta.locator(".tag-chip").filter({hasText:"経営"}).waitFor();
  await popover.getByLabel("名前を入力して付ける").fill("詳細で作る");
  await popover.getByLabel("名前を入力して付ける").press("Enter");
  await meta.locator(".tag-chip").filter({hasText:"詳細で作る"}).waitFor();
  await page.keyboard.press("Escape");
  await popover.waitFor({state:"hidden"});
  check(await page.evaluate(()=>document.activeElement?.getAttribute("aria-label"))==="タグを追加","Escape must return focus to the plus button");
  await add.click();await popover.waitFor();
  await page.locator(".topbar-title h1").click();
  await popover.waitFor({state:"hidden"});
  await meta.getByRole("button",{name:"タグ「詳細で作る」を外す",exact:true}).focus();
  await page.keyboard.press("Enter");
  await meta.locator(".tag-chip").filter({hasText:"詳細で作る"}).waitFor({state:"detached"});
  check((await page.evaluate(()=>window.monBrowserFixture.tags.snapshot().registry.map(tag=>tag.name))).includes("詳細で作る")===false,"vanished tag remains in the backend registry");
  await page.evaluate(()=>{window.monBrowserFixture.tags.failure="模擬の保存失敗";});
  await meta.getByRole("button",{name:"タグ「経営」を外す",exact:true}).click();
  await meta.locator(".tag-inline-error").filter({hasText:"模擬の保存失敗"}).waitFor();
  check(await meta.locator(".tag-chip").filter({hasText:"経営"}).count()===1,"failed removal must keep the tag");
  await page.evaluate(()=>{window.monBrowserFixture.tags.failure="";});
  results.push("detail shows tags right of the created-at text; the plus popover attaches existing and new names, Esc/outside close it, the cross removes, failures are shown");

  // 狭い幅と、タグが多いときの畳み。
  await page.setViewportSize({width:390,height:800});
  check(await page.evaluate(()=>document.documentElement.scrollWidth<=document.documentElement.clientWidth+1),"detail overflows horizontally at 390px");
  await page.screenshot({path:capturePath("meeting-tags-detail-390.png")});
  await page.setViewportSize({width:1280,height:900});
  await page.locator(".sidebar").getByRole("button",{name:"会議一覧",exact:true}).click();
  await page.getByRole("heading",{name:"会議一覧",exact:true}).waitFor();
  const many=Array.from({length:40},(_,index)=>`タグ${index+1}`);
  await page.evaluate(([seed,many])=>window.monBrowserFixture.tags.seed({...seed,"meeting-5":many}),[seed,many]);
  await reload();
  const toggle=page.getByRole("button",{name:/^すべてのタグを表示（\d+件）$/});
  await toggle.waitFor();
  check(await toggle.getAttribute("aria-expanded")==="false","collapsed toggle lacks aria-expanded=false");
  const list=page.locator(".tag-filter-list");
  const collapsedHeight=await list.evaluate(element=>element.clientHeight);
  check(collapsedHeight<=72&&await list.evaluate(element=>element.scrollHeight>element.clientHeight),"band must collapse to two rows when it overflows");
  await toggle.click();
  const open=page.getByRole("button",{name:"一部だけ表示",exact:true});
  check(await open.getAttribute("aria-expanded")==="true","expanded toggle lacks aria-expanded=true");
  check(await list.evaluate(element=>element.scrollHeight<=element.clientHeight+1),"expanded band still clips tags");
  await open.click();
  await page.setViewportSize({width:390,height:800});
  check(await page.evaluate(()=>document.documentElement.scrollWidth<=document.documentElement.clientWidth+1),"list overflows horizontally at 390px");
  results.push("band collapses past two rows with an expandable toggle and the list keeps no horizontal overflow at 390px");

  // 会議一覧の行で付け外し。
  await page.setViewportSize({width:1280,height:900});
  const reseed=async()=>{await page.evaluate(seed=>{window.monBrowserFixture.tags.failure="";window.monBrowserFixture.tags.seed(seed);},seed);await reload();};
  await reseed();
  const plus=title=>row(title).getByRole("button",{name:/にタグを追加$/});
  const cross=(title,tag)=>row(title).locator(".tag-chip").filter({hasText:tag}).getByRole("button");
  const visible=locator=>locator.evaluate(element=>{const style=getComputedStyle(element);return style.display!=="none"&&style.opacity!=="0"&&style.pointerEvents!=="none";});
  const focused=locator=>locator.evaluate(element=>element===document.activeElement);
  const hover=title=>row(title).locator("td").nth(2).hover();
  const rest=async()=>{await page.mouse.move(1200,10);await page.evaluate(()=>document.activeElement?.blur());};
  const announced=page.locator(".meetings-card > p.sr-only[role=status]");
  const openedDetail=()=>page.locator(".meeting-detail-status").count();
  const waitFocus=locator=>locator.evaluate(element=>new Promise((resolve,reject)=>{let left=100;const poll=()=>element===document.activeElement?resolve():--left?setTimeout(poll,20):reject(Error("focus did not arrive: "+document.activeElement?.outerHTML.slice(0,120)));poll();}));

  // macOS の WebKit は、素の Tab ではボタンに移らない。
  const tabKey=page.context().browser().browserType().name()==="webkit"?"Alt+Tab":"Tab";

  await rest();
  check(!await visible(plus("定例会議"))&&!await visible(cross("定例会議","定例")),"row tag controls must be hidden at rest");
  await hover("定例会議");
  check(await visible(plus("定例会議"))&&await visible(cross("定例会議","定例"))&&!await visible(plus("月次")),"hover must reveal only that row's controls");
  await rest();
  await search.focus();
  const first=row("定例会議").locator(".meeting-name");
  for(let count=0;count<60&&!await focused(first);count++)await page.keyboard.press(tabKey);
  check(await focused(first)&&await visible(plus("定例会議"))&&await visible(cross("定例会議","定例")),"keyboard focus in a row must reveal its controls");
  await page.keyboard.press(tabKey);
  check(await focused(page.getByRole("button",{name:"「定例会議（週次）」のタグ「プロジェクトA」を外す",exact:true})),"Tab must reach the first cross, named with the meeting");
  await page.keyboard.press(tabKey);await page.keyboard.press(tabKey);
  check(await focused(plus("定例会議")),"Tab must reach the plus button after the crosses");
  await rest();

  // タグのない行は、タグのある行と同じ高さを取り、会議名と「＋」の間隔はタグと同じ。
  const layout=title=>row(title).evaluate(element=>{const name=element.querySelector(".meeting-name").getBoundingClientRect(),first=element.querySelector(".tag-chip, .tag-add-button")?.getBoundingClientRect();return{height:element.getBoundingClientRect().height,gap:first?first.top-name.bottom:null};});
  const tagged=await layout("定例会議"),empty=await layout("障害対応");
  // 表の先頭の行は、罫線の分だけ0.5px高い。
  const level=(a,b)=>Math.abs(a-b)<=0.5;
  check(Math.abs(tagged.gap-6)<=0.5&&empty.gap===tagged.gap&&level(empty.height,tagged.height),`untagged row differs from a tagged row: ${JSON.stringify({tagged,empty})}`);
  await hover("障害対応");
  const hovered=await layout("障害対応");
  check(await visible(plus("障害対応"))&&hovered.height===empty.height&&hovered.gap===empty.gap,`hover changed an untagged row: ${JSON.stringify({empty,hovered})}`);
  await rest();
  await page.getByRole("button",{name:"選択",exact:true}).click();
  const stop=page.getByRole("button",{name:"選択をやめる",exact:true});await stop.waitFor();
  const selecting=[await layout("定例会議"),await layout("障害対応")];
  check(level(selecting[0].height,selecting[1].height),`selection mode rows differ: ${JSON.stringify(selecting)}`);
  await stop.click();await rest();
  results.push("row controls appear on hover or keyboard focus only, in name-order Tab order, and untagged rows match tagged rows");

  await hover("障害対応");await plus("障害対応").click();
  const rowPopover=page.getByRole("dialog",{name:"「障害対応の振り返り」にタグを追加",exact:true});
  await rowPopover.waitFor();
  check(await focused(rowPopover.getByLabel("名前を入力して付ける")),"row popover must focus the name field");
  await rowPopover.getByRole("button",{name:"経営",exact:true}).click();
  await row("障害対応").locator(".tag-chip").filter({hasText:"経営"}).waitFor();
  check(await rowPopover.isVisible()&&await chip("経営").innerText().then(text=>/2$/.test(text.trim())),"choosing a tag must keep the popover and update the band");
  await rowPopover.getByLabel("名前を入力して付ける").fill("行で作る");
  await rowPopover.getByRole("button",{name:"付ける",exact:true}).click();
  await row("障害対応").locator(".tag-chip").filter({hasText:"行で作る"}).waitFor();
  await page.keyboard.press("Escape");
  await rowPopover.waitFor({state:"hidden"});
  check(await focused(plus("障害対応")),"Escape must return focus to the row's plus button");
  await plus("障害対応").click();await rowPopover.waitFor();
  await plus("障害対応").click();await rowPopover.waitFor({state:"hidden"});
  check(await openedDetail()===0,"the plus button must not open the meeting");
  await rest();
  await hover("障害対応");await cross("障害対応","行で作る").click();
  await row("障害対応").locator(".tag-chip").filter({hasText:"行で作る"}).waitFor({state:"detached"});
  check(await announced.innerText()==="「障害対応の振り返り」のタグ「行で作る」を外しました。"&&await openedDetail()===0,"removal must be announced without opening the meeting");
  await page.mouse.move(1200,10);
  check(!await visible(plus("障害対応")),"a mouse removal must not leave the row's controls showing");
  await cross("定例会議","プロジェクトA").focus();await page.keyboard.press("Enter");
  await row("定例会議").locator(".tag-chip").filter({hasText:"プロジェクトA"}).waitFor({state:"detached"});
  await waitFocus(plus("定例会議"));
  await page.evaluate(()=>{window.monBrowserFixture.tags.failure="模擬の保存失敗";});
  await rest();await hover("定例会議");await cross("定例会議","定例").click();
  await row("定例会議").locator(".tag-inline-error").filter({hasText:"模擬の保存失敗"}).waitFor();
  check(await row("定例会議").locator(".tag-chip").count()===1,"failed removal must keep the tag");
  await page.evaluate(()=>{window.monBrowserFixture.tags.failure="";});
  await plus("定例会議").click();
  check(await row("定例会議").locator(".tag-inline-error").count()===0,"reopening the picker must clear the old failure");
  await page.keyboard.press("Escape");
  results.push("row plus attaches existing and new names and toggles, the cross removes with an announcement, failures show in the row, and neither opens the meeting");

  // 絞り込み中に外して行が消えるとき：次の会議名、末尾なら前の会議名、なければ検索欄。
  await reseed();await rest();
  await chip("定例").click();
  await cross("定例会議","定例").focus();await page.keyboard.press("Enter");
  await row("定例会議").waitFor({state:"detached"});
  await waitFocus(row("月次").locator(".meeting-name"));
  check(await announced.innerText()==="「定例会議（週次）」のタグ「定例」を外しました。","a row that leaves must still be announced");
  await chip("定例").click();await reseed();await rest();
  await chip("定例").click();await hover("月次");await cross("月次","定例").click();
  await row("月次").waitFor({state:"detached"});
  await waitFocus(row("定例会議").locator(".meeting-name"));
  await chip("定例").click();await reseed();await rest();
  await chip("定例").click();await search.fill("月次");await hover("月次");await cross("月次","定例").click();
  await page.locator(".empty-meetings").waitFor();
  await waitFocus(search);
  await search.fill("");await chip("定例").click();await rest();
  await chip("採用").click();await cross("採用面接","採用").focus();await page.keyboard.press("Enter");
  await rows().nth(titles.length-1).waitFor();
  await waitFocus(plus("採用面接"));
  results.push("removing a filtered tag moves focus to the next, previous or search field and announces it; a vanished tag keeps the row and focuses its plus button");

  // 複数選択中は出さない。書き込みの制限中は押せない。
  await reseed();await rest();
  await page.getByRole("button",{name:"選択",exact:true}).click();
  check(await page.locator(".meeting-table .tag-add-button, .meeting-table .tag-remove").count()===0&&(await names(row("定例会議"))).length===2,"selection mode must show read-only tags");
  await page.getByRole("button",{name:"選択をやめる",exact:true}).click();
  await page.evaluate(()=>{window.monBrowserFixture.writeState={readOnly:true,reasons:[],salvageAvailable:false};});
  await page.evaluate(()=>window.__TAURI_INTERNALS__.invoke("plugin:event|emit",{event:"data-state-changed",payload:null}));
  await page.waitForFunction(()=>[...document.querySelectorAll(".meeting-table .tag-add-button, .meeting-table .tag-remove")].every(element=>element.disabled));
  await page.evaluate(()=>{window.monBrowserFixture.writeState=null;});
  await page.evaluate(()=>window.__TAURI_INTERNALS__.invoke("plugin:event|emit",{event:"data-state-changed",payload:null}));
  await page.waitForFunction(()=>[...document.querySelectorAll(".meeting-table .tag-add-button, .meeting-table .tag-remove")].every(element=>!element.disabled));
  // 画面の下端の行では、入力欄を行の上に開き、編集中の行（会議名とタグ）を隠さない。
  await page.setViewportSize({width:1280,height:700});
  await plus("障害対応").focus();await page.keyboard.press("Enter");
  await rowPopover.waitFor();
  const editing=await row("障害対応").boundingBox(),bounds=await rowPopover.boundingBox();
  check(bounds.y>=0&&bounds.y+bounds.height<=editing.y,`popover of a bottom row must open above the row without covering it: ${bounds.y+bounds.height} > ${editing.y}`);
  await rowPopover.getByLabel("名前を入力して付ける").fill("定");
  const narrowed=await rowPopover.boundingBox();
  check(narrowed.y+narrowed.height<=editing.y,"popover must stay above the row while its choices are filtered");
  await page.keyboard.press("Escape");
  results.push("selection mode is read-only, a write lock disables the row controls and a bottom row opens its popover above the row");

  // ホバーのない操作（タッチ）では行に出さず、「…」の「タグを編集」を使う。
  const touch=await page.context().browser().newContext({viewport:{width:390,height:844},hasTouch:true,isMobile:true});
  try{
    await detailUI.routeFixture(touch,"browser-fixture.js");
    const phone=await touch.newPage();
    await phone.goto(new URL("/",page.url()).href);
    await phone.waitForFunction(()=>!!window.monBrowserFixture);
    await phone.getByRole("button",{name:"会議A",exact:true}).waitFor();
    await phone.evaluate(()=>window.monBrowserFixture.tags.seed({"meeting-0":["定例"]}));
    // この画面は実時間。直前の読み込みから1秒たってから、ウィンドウに戻る。
    await phone.waitForTimeout(1100);
    await phone.evaluate(()=>window.dispatchEvent(new Event("focus")));
    await phone.locator(".meeting-table .tag-chip").filter({hasText:"定例"}).waitFor();
    check(await phone.evaluate(()=>matchMedia("(hover: none)").matches),"touch emulation must report hover:none");
    check(await phone.locator(".meeting-table .tag-add-button:visible, .meeting-table .tag-remove:visible").count()===0,"touch must not offer row tag controls");
    const heights=await phone.locator(".meeting-table tbody tr").evaluateAll(list=>list.map(item=>item.getBoundingClientRect().height));
    check(heights.length===2&&Math.abs(heights[0]-heights[1])<=0.5,`touch rows with and without tags differ: ${heights}`);
    await phone.locator(".meeting-table tbody tr").first().getByRole("button",{name:/の操作$/}).tap();
    await phone.getByRole("menuitem",{name:"タグを編集",exact:true}).tap();
    await phone.getByRole("dialog",{name:"タグを編集",exact:true}).waitFor();
  }finally{await touch.close();}
  results.push("touch shows read-only row tags and edits them from the row menu");
  return {passed:results.length,results};
}
