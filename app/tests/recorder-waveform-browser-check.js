// Production mini panel, synthetic telemetry only; no native audio capture.
async (page, capturePath=path=>`output/recorder-panel-ui/${path}`, detailUI) => {
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  // Install before the fixture creates timers; let startup load naturally,
  // then advance telemetry and freshness through every callback with runFor.
  await page.clock.install({time:new Date("2026-11-01T00:00:00.000Z")});
  await detailUI.routeFixture(page.context(), "application-close-browser-fixture.js");
  await page.setViewportSize({width:227,height:101});
  await page.goto("http://127.0.0.1:1420/?window=recorder");
  await page.waitForFunction(()=>!!window.closeFixture);
  // The displays refresh every 250 ms (DISPLAY_INTERVAL_MS): each step advances one refresh, and expiry (1000 ms) is crossed by a refresh strictly after it.
  const report=async(microphone,system,waveform=null)=>{await page.evaluate(([microphone,system,waveform])=>{
    const f=window.closeFixture,track=peak=>typeof peak==="string"?{state:peak,windowFrames:null,ageMs:null,rms:null,peak:null}:{state:"measured",windowFrames:4800,ageMs:0,rms:peak/2,peak};
    f.inputLevels={schemaVersion:2,ownerId:f.recording.sessionId,revision:(f.inputLevels?.revision??0)+1,reportAgeMs:0,microphone:track(microphone),system:track(system),waveform};
  },[microphone,system,waveform]);await page.clock.runFor(250);};
  // Saved-audio bins ending at bin `last`, published at the recorder time where
  // `last` is the right-most slot (one second display delay).
  const saved=(last,microphone,system)=>({binMs:250,elapsedMs:(last+1)*250+1000,microphone:{firstBin:last+1-microphone.length,bins:microphone},system:{firstBin:last+1-system.length,bins:system}});
  const states=(m,s)=>page.waitForFunction(([m,s])=>{const waves=document.querySelectorAll('.mini-waveform');return waves[0]?.dataset.levelState===m&&waves[1]?.dataset.levelState===s;},[m,s]);
  const bars=input=>page.locator(`[data-source="${input}"] .mini-waveform line`);
  const lineCounts=(m,s)=>page.waitForFunction(([m,s])=>["microphone","system"].every((input,i)=>document.querySelectorAll(`[data-source="${input}"] .mini-waveform line`).length===[m,s][i]),[m,s]);
  // [x, y1, y2] of every bar. The right-most slot is x=254, one slot is 4 wide,
  // and a bin without saved audio is drawn as nothing.
  const shape=input=>bars(input).evaluateAll(lines=>lines.map(line=>["x2","y1","y2"].map(name=>Math.round(Number(line.getAttribute(name))*10)/10)));
  const rightEdge=async input=>Number(await bars(input).last().getAttribute("x2"));
  const title=input=>page.locator(`[data-source="${input}"] .mini-waveform`).getAttribute("title");
  await page.evaluate(async()=>{
    const f=window.closeFixture;
    await f.recordChanged({phase:"recording",sessionId:crypto.randomUUID(),meetingId:crypto.randomUUID(),elapsedMs:24000});
    f.refreshInputStatus=true;
    f.queueState={lanes:{microphone:[],system:[]},closed:{},loss:{microphone:0,system:0}};
    const binding={state:"connected",sourceEpoch:1,interruptions:0,reason:null};
    f.inputStatus={schemaVersion:4,ownerId:f.recording.sessionId,revision:1,reportAgeMs:0,microphone:binding,system:binding,notices:[],noticeLoss:{microphone:0,system:0}};
  });
  await page.waitForFunction(()=>document.querySelector('.mini-input-indicator')?.dataset.inputState==="connected");
  await page.clock.pauseAt(new Date("2026-11-01T01:00:00.000Z"));
  await report("waiting","waiting");await states("waiting","waiting");
  check(await bars("microphone").count()===0&&await bars("system").count()===0,"connected inputs invented a waveform");
  results.push("connection before the recorder has a time origin shows no invented waveform");
  await report(.25,.81,saved(10,[250],[810]));await states("measured","measured");await lineCounts(1,1);
  check(JSON.stringify(await shape("microphone"))==="[[254,10,26]]"&&JSON.stringify(await shape("system"))==="[[254,3.6,32.4]]",`separate bins did not drive separate bars: ${JSON.stringify([await shape("microphone"),await shape("system")])}`);
  await page.clock.runFor(350);
  // The time axis is the publication's own recorder time: polling an unchanged revision neither duplicates data nor moves the bars on this window's clock.
  check(await bars("microphone").count()===1&&await rightEdge("microphone")===254,"polling the same revision duplicated waveform data or moved the time axis without new data");
  results.push("separate saved-audio bins drive gray bars that stay where the recorder published them; polling an unchanged revision neither duplicates nor moves them");
  await report(0,"quiet",saved(15,[null,null,null,null,0],[-1,-1,null,-1,-1]));await states("measured","quiet");await lineCounts(2,5);
  check(JSON.stringify(await shape("microphone"))==="[[234,10,26],[254,17,19]]",`saved silence did not draw a flat bar at its own time: ${JSON.stringify(await shape("microphone"))}`);
  check(JSON.stringify(await shape("system"))==="[[234,3.6,32.4],[238,17,19],[242,17,19],[250,17,19],[254,17,19]]",`quiet PC audio and a gap are not distinct: ${JSON.stringify(await shape("system"))}`);
  check(await title("microphone")==="マイク：無音"&&await title("system")==="PC音声：無音"&&await page.getByRole('img',{name:'PC音声の音声波形：無音',exact:true}).count()===1,"quiet PC audio was not announced as silence");
  results.push("quiet PC audio draws the flat minimum bar and says silence; a bin without saved audio stays blank");
  await report(.25,"waiting",saved(17,[250,250],[null,null]));await states("measured","waiting");await lineCounts(4,5);
  check(await rightEdge("microphone")===254&&await rightEdge("system")===246,"missing PC audio fabricated a signal or kept its old bar at the right edge");
  check(await title("system")==="PC音声：音声未受信"&&await title("microphone")==="マイク：入力中","right-edge descriptions do not follow the newest bins");
  check(!(await page.locator('.mini-shell').innerText()).match(/要対応|マイク|PC音声|録音中|未受信|確認不可/),"absent PC signal added unwanted text");
  check(await page.getByRole('img',{name:'マイク',exact:true}).count()===1&&await page.getByRole('img',{name:'PC音声',exact:true}).count()===1,"source icons lost accessible names");
  results.push("a missing PC signal stays blank without hiding its accessible icon");
  await page.clock.runFor(1250);await states("stale","waiting");
  // Nothing is drawn that was not received: with no new publication the bars hold still instead of scrolling away on a local clock.
  check(await bars("microphone").count()===4&&await rightEdge("microphone")===254&&await rightEdge("system")===246,"expired telemetry erased prior bars or moved them without new data");
  check(await title("microphone")==="マイク：更新なし","expired telemetry was still described as input");
  results.push("expired telemetry keeps prior bars where they were; they do not scroll without new data");
  await page.evaluate(()=>{window.closeFixture.refreshInputStatus=false;});
  // The connection status keeps its last value until the update has been missing for 5 s (the waveform's own expiry is 1 s).
  await page.clock.runFor(5500);
  await page.waitForFunction(()=>document.querySelector('.mini-input-indicator')?.dataset.inputState==="stale");
  await report(.64,"quiet",saved(30,[640],[-1]));await states("measured","quiet");
  await page.waitForFunction(()=>document.querySelector('[data-source="microphone"] .mini-waveform line:last-of-type')?.getAttribute("x2")==="254");
  check(await page.locator('.mini-input-indicator').first().getAttribute("data-input-state")==="stale","the connection status was not stale during this check");
  check(JSON.stringify((await shape("microphone")).at(-1))==="[254,5.2,30.8]"&&JSON.stringify((await shape("system")).at(-1))==="[254,17,19]"&&await bars("microphone").count()===5,"a stale connection status erased saved-audio bars");
  results.push("saved-audio bars stay visible while the connection status is stale");
  await page.evaluate(()=>{window.closeFixture.refreshInputStatus=true;});
  // A recorder publishing every 100 ms whose newest confirmed bin trails its clock by 600 ms.
  const stream=(origin,playing)=>page.evaluate(([origin,playing])=>{
    const f=window.closeFixture,values=[.04,.09,.36,.81,.25,.16,.64,.49,.09,.01,.25,.64,.36,.16,.04,.49],started=Date.now();
    const track=(state,peak)=>state==="measured"?{state,windowFrames:4800,ageMs:0,rms:peak/2,peak}:{state,windowFrames:null,ageMs:null,rms:null,peak:null};
    const publish=()=>{
      const elapsedMs=origin+Date.now()-started,end=Math.floor((elapsedMs-600)/250),firstBin=end-120;
      const lane=value=>({firstBin,bins:Array.from({length:120},(_,i)=>value(firstBin+i))});
      f.inputLevels={schemaVersion:2,ownerId:f.recording.sessionId,revision:(f.inputLevels?.revision??0)+1,reportAgeMs:0,
        microphone:track("measured",values[end%16]),system:playing?track("measured",values[(end*3+5)%16]):track("quiet"),
        waveform:{binMs:250,elapsedMs,microphone:lane(k=>Math.round(values[k%16]*1000)),system:lane(k=>playing?Math.round(values[(k*3+5)%16]*1000):-1)}};
    };
    clearInterval(window.miniWaveformFixtureTimer);publish();window.miniWaveformFixtureTimer=setInterval(publish,100);
  },[origin,playing]);
  const layout=async()=>page.locator('.mini-shell').evaluate(shell=>{
    const grip=shell.querySelector('.mini-drag'),r=grip.getBoundingClientRect(),dot=shell.querySelector('.mini-drag-dots').getBoundingClientRect();
    const buttons=[...shell.querySelectorAll('.mini-bottom button')].map(b=>b.getBoundingClientRect());
    const wave=[...shell.querySelectorAll('.mini-waveform')].map(w=>getComputedStyle(w).color);
    return {center:(r.top+r.bottom)/2,dotCenter:(dot.top+dot.bottom)/2,border:getComputedStyle(grip).borderRightWidth,overflow:shell.scrollWidth>shell.clientWidth||shell.scrollHeight>shell.clientHeight,buttonsFit:buttons.every(b=>b.x>=0&&b.right<=innerWidth&&b.y>=0&&b.bottom<=innerHeight),colors:wave};
  });
  await stream(100000,true);await page.clock.runFor(1000);await lineCounts(64,64);
  for(const theme of ["light","dark"]){
    await page.evaluate(theme=>document.documentElement.dataset.theme=theme,theme);
    const geometry=await layout();
    check(Math.abs(geometry.center-50.5)<.1&&Math.abs(geometry.dotCenter-50.5)<.1&&geometry.border==="0px"&&!geometry.overflow&&geometry.buttonsFit,`grip alignment, divider removal or controls invalid: ${JSON.stringify(geometry)}`);
    check(geometry.colors[0]===geometry.colors[1]&&["rgb(146, 149, 156)","rgb(161, 161, 170)"].includes(geometry.colors[0]),"waveforms are not matching gray tones");
    await page.screenshot({path:capturePath(`mini-panel-${theme}.png`)});
    results.push(`${theme}: centered six-dot grip has no divider; controls and matching gray waveforms fit 227×101`);
  }
  await stream(200000,false);await page.clock.runFor(1000);await states("measured","quiet");await lineCounts(64,64);
  check((await shape("system")).every(([,y1,y2])=>y1===17&&y2===19),"PC audio without playback did not draw flat minimum bars");
  for(const theme of ["light","dark"]){
    await page.evaluate(theme=>document.documentElement.dataset.theme=theme,theme);
    await page.screenshot({path:capturePath(`mini-panel-quiet-${theme}.png`)});
  }
  results.push("PC audio without playback fills the whole window with flat bars in both themes");
  await page.evaluate(()=>{window.closeFixture.failInputLevels=true;});await page.clock.runFor(250);await states("unavailable","unavailable");
  check(await bars("microphone").count()>0&&await bars("system").count()>0,"a failed level read cleared saved-audio history");
  const heldEdges=[await rightEdge("microphone"),await rightEdge("system")];
  await page.clock.runFor(2000);
  check(await rightEdge("microphone")===heldEdges[0]&&await rightEdge("system")===heldEdges[1],"failed level reads moved the bars on this window's clock");
  await page.evaluate(()=>{window.closeFixture.failInputLevels=false;});await page.clock.runFor(500);await states("measured","quiet");await lineCounts(64,64);
  results.push("failed reads hold the history still; the next publications move it to the present and fill the whole gap");
  await page.evaluate(()=>{clearInterval(window.miniWaveformFixtureTimer);window.closeFixture.failInputLevels=true;});await page.clock.runFor(250);await states("unavailable","unavailable");
  // A lasting read failure draws nothing new: the last received bars stay as they were, however long it lasts.
  const heldCounts=[await bars("microphone").count(),await bars("system").count()];
  await page.clock.runFor(18000);
  check(heldCounts.every(count=>count>0)&&await bars("microphone").count()===heldCounts[0]&&await bars("system").count()===heldCounts[1],"a lasting read failure scrolled or erased the last received bars");
  results.push("a lasting read failure keeps both waveforms exactly as last received");
  await page.evaluate(()=>window.closeFixture.recordChanged({phase:"stopping"}));
  await page.locator('.mini-stop').waitFor({state:"detached"});
  await page.clock.runFor(16);await states("unavailable","unavailable");
  const reads=await page.evaluate(()=>window.closeFixture.calls.filter(c=>c.command==="get_recording_levels").length);
  await page.clock.runFor(500);
  check(await page.evaluate(()=>window.closeFixture.calls.filter(c=>c.command==="get_recording_levels").length)===reads,"stopping kept polling audio");
  results.push("stopping clears signals and stops telemetry polling");
  return {passed:results.length,results,nativeRecording:false};
}
