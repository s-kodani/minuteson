// 会議一覧は、起動時に1回、録音の保存が終わるたびに1回だけ読む。
async page => {
  const results=[],check=(ok,message)=>{if(!ok)throw Error(message);};
  // 画面が呼ぶコマンドを数え、イベント登録の失敗・保留と、復旧した内容を差し込む。
  await page.addInitScript(()=>{
    const stored=JSON.parse(sessionStorage.getItem("monListControl")??"{}");
    const control=window.monList={counts:{},failListen:!!stored.fail,holdListen:!!stored.hold,release:undefined,title:undefined,recovery:undefined};
    const internals=window.__TAURI_INTERNALS__??={};
    let inner;
    const wrapped=async(command,args,options)=>{
      control.counts[command]=(control.counts[command]??0)+1;
      if(command==="plugin:event|listen"&&args.event==="recordings-recovered"){
        if(control.failListen)throw Error("模擬登録失敗");
        if(control.holdListen)await new Promise(resolve=>{control.release=resolve;});
      }
      if(command==="get_recording_recovery"&&control.recovery)return structuredClone(control.recovery);
      const value=await inner(command,args,options);
      return command==="list_meetings"&&control.title?value.map((row,index)=>index?row:{...row,title:control.title,updatedAt:row.updatedAt+1}):value;
    };
    Object.defineProperty(internals,"invoke",{configurable:true,enumerable:true,get:()=>inner&&wrapped,set:value=>{inner=value;}});
  });
  const settle=async()=>{for(let i=0;i<5;i++){await page.clock.runFor(200);await page.waitForTimeout(20);}};
  const boot=async control=>{
    await page.evaluate(control=>sessionStorage.setItem("monListControl",JSON.stringify(control)),control);
    await page.reload();
    await page.getByRole("button",{name:"通知一覧",exact:true}).waitFor();
    await settle();
  };
  const counts=()=>page.evaluate(()=>["list_meetings","get_meeting_list_diagnostics","list_meeting_tags"].map(command=>window.monList.counts[command]??0));
  const meeting=name=>page.getByRole("button",{name,exact:true});

  await boot({});
  await meeting("会議A").waitFor();
  check(String(await counts())==="1,1,1",`起動時の一覧・診断・タグの読み取りが1回ではない (${await counts()})`);
  results.push("startup reads the meeting list, its diagnostics and tags once");

  await boot({fail:true});
  await meeting("会議A").waitFor();
  check(String(await counts())==="1,1,1",`登録に失敗した起動で読み取りが1回ではない (${await counts()})`);
  results.push("a failed event registration still reads the list once");

  await boot({hold:true});
  await page.waitForFunction(()=>window.monList.release);
  await page.evaluate(()=>{window.monList.title="登録中に復旧した会議";window.monList.release();});
  await meeting("登録中に復旧した会議").waitFor();
  await settle();
  check((await counts())[0]===1,`登録を待った起動で一覧を ${(await counts())[0]} 回読んだ`);
  results.push("a recovery that finished during registration is in the single startup read");

  // 録音の保存の終了。Rust は、回復の状態、回復の通知、録音の段階の順で知らせる。
  await boot({});
  let revision=0,recoveryRevision=0;
  const record=phase=>page.evaluate(async([phase,revision])=>{
    const idle=phase==="idle"||phase==="error";
    const snapshot={revision,phase,elapsedMs:0,microphoneConnected:!idle,systemAudioConnected:!idle,
      meetingId:phase==="idle"?null:"meeting-0",sessionId:phase==="idle"?null:"430d3e77-22f6-4b96-96fb-5bf3b4b1fd65",errorMessage:phase==="error"?"合成の保存失敗":null};
    window.monBrowserFixture.recording=snapshot;
    await window.monBrowserFixture.emitRecordingSnapshot(structuredClone(snapshot));
  },[phase,++revision]);
  const emit=(event,payload)=>page.evaluate(([event,payload])=>window.__TAURI_INTERNALS__.invoke("plugin:event|emit",{event,payload}),[event,payload]);
  const save=async title=>{
    await record("recording");await settle();
    await record("stopping");await settle();
    await page.evaluate(([title,revision])=>{
      const control=window.monList;
      control.title=title;control.counts={};
      control.recovery={runId:"saved",revision,phase:"completed",origin:"stop",targetSessionId:null,error:null,
        items:[{sessionId:"session-"+revision,meetingId:"meeting-"+(revision-1),meetingTitle:title,phase:"succeeded",startedAtMs:0,error:null}]};
    },[title,++recoveryRevision]);
    // Rust と同じく、合図は間を空けずに届く。
    await emit("recording-recovery-changed",null);
    await emit("recordings-recovered",["meeting-"+(recoveryRevision-1)]);
    await record("idle");
    await page.waitForFunction(()=>(window.monList.counts.get_recording_recovery??0)>0);
    await settle();
  };
  // 録音した会議は、回復の項目の会議にそろえる。
  await save("保存した会議");
  await meeting("保存した会議").waitFor();
  check((await counts())[0]===1,`録音の保存後に一覧を ${(await counts())[0]} 回読んだ`);
  results.push("a saved recording rereads the list once");

  // 回復の通知が届かなくても、回復の状態か録音の段階で1回読む。
  await record("recording");await settle();
  await page.evaluate(()=>{window.monList.counts={};window.monList.title="通知なしで保存した会議";});
  await record("idle");await settle();
  await meeting("通知なしで保存した会議").waitFor();
  check((await counts())[0]===1,`通知のない停止で一覧を ${(await counts())[0]} 回読んだ`);
  results.push("a stop without a recovery notification still rereads the list");

  // 保存に失敗したときは、回復の通知がないので録音の段階で読む。
  await record("recording");await settle();
  await page.evaluate(()=>{window.monList.counts={};window.monList.title="保存できなかった会議";});
  await record("error");await settle();
  await meeting("保存できなかった会議").waitFor();
  check((await counts())[0]===1,`保存の失敗で一覧を ${(await counts())[0]} 回読んだ`);
  results.push("a failed save rereads the list once");

  return {passed:results.length,results};
}
