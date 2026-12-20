import assert from "node:assert/strict";
import test from "node:test";
import { addSpeaker, assignSpeakers, canonicalPayload, mergeSpeaker, projectTranscript, activeSpeakers, type Analysis, type DraftPayload } from "../src/transcript-state.ts";
import { filterUtterances, searchHighlights, searchTerm, speakerUtteranceCounts, splitPosition, splitUtterance, textPieces } from "../src/transcript-state.ts";
const base:Analysis={id:"base",meetingId:"m",contentHash:"h",speakers:["a","b","c"].map(id=>({id,label:id,displayName:null})),utterances:[
  {id:"u",startUs:0,endUs:10,recognizedText:"原文",effectiveText:"原文",attributionState:"overlap",speakerIds:["a","b"]},
  {id:"v",startUs:10,endUs:20,recognizedText:"未確認",effectiveText:"未確認",attributionState:"unknown",speakerIds:[]},
]};
const empty=():DraftPayload=>({schema_version:4,...{manual_speakers:[],speaker_merges:[],utterance_splits:[]},speaker_names:[],utterances:[]});
const manual="manual:eb3f25d0-b461-4623-86cc-649a0a3a150a";
const children:[string,string]=["split:97869d35-27c6-405b-89b2-31b759ef5e66","split:5a81a30b-b6e2-420a-a3b0-94851a97c03d"];
test("projection preserves stored order without splits and uses native track tie breaking with splits",()=>{
  const b=structuredClone(base);b.utterances.reverse();
  assert.deepEqual(projectTranscript(b,empty()).utterances.map(u=>u.id),["v","u"]);
  b.utterances[0].startUs=0;b.utterances[0].trackId="a-track";b.utterances[1].trackId="z-track";
  const p=splitUtterance(b,empty(),"u",5,1,children);
  assert.deepEqual(projectTranscript(b,p).utterances.map(u=>u.id),["v",children[0],children[1]]);
});
test("split preserves every grapheme, times, source original, explicit assignments and immutable base",()=>{
  const b=structuredClone(base);b.utterances[0].effectiveText="はい👨‍👩‍👧‍👦。いいえ。";
  const before=structuredClone(b),p=splitUtterance(b,empty(),"u",5,4,children,[["a"],[]]);
  const view=projectTranscript(b,p),parts=view.utterances.filter(u=>u.sourceUtteranceId==="u");
  assert.deepEqual(b,before);assert.equal(p.schema_version,4);
  assert.equal(parts.map(u=>u.effectiveText).join(""),b.utterances[0].effectiveText);
  assert.equal(parts[0].effectiveText,"はい👨‍👩‍👧‍👦。");
  assert.deepEqual(parts.map(u=>[u.startUs,u.endUs]),[[0,5],[5,10]]);
  assert.deepEqual(parts.map(u=>u.speakerIds),[["a"],[]]);
  assert.ok(parts.every(u=>u.recognizedText==="原文"&&u.recognitionIsSource));
});
test("splitting an edited child flattens the same base operation without losing sibling edits",()=>{
  const p=splitUtterance(base,empty(),"u",5,1,children);
  p.utterances.push({utterance_id:children[1],effective_text:"後半の編集",speaker_ids:["c"]});
  const next=splitUtterance(base,p,children[1],7,2,["split:3aa151cb-3f66-4b09-8a03-e6717d5d6043","split:40417ddf-63e5-4a03-b457-6556e558b39b"]);
  assert.equal(next.utterance_splits?.length,1);assert.equal(next.utterance_splits?.[0].parts.length,3);
  assert.equal(next.utterance_splits?.[0].source_effective_text,"原後半の編集");
  assert.equal(next.utterance_splits?.[0].parts[0].id,children[0]);
  assert.deepEqual(projectTranscript(base,next).utterances.filter(u=>u.sourceUtteranceId).map(u=>u.speakerIds),[["a","b"],["c"],["c"]]);
  assert.equal(mergeSpeaker(base,next,"b","a").schema_version,4);
  assert.equal(addSpeaker(base,next,manual,"新しい話者").schema_version,4);
});
test("split rejects endpoints, duplicate IDs, empty portions and unknown assignments",()=>{
  for(const at of [0,10,5.5,NaN])assert.throws(()=>splitUtterance(base,empty(),"u",at,1,children));
  for(const offset of [0,2,1.5])assert.throws(()=>splitUtterance(base,empty(),"u",5,offset,children));
  assert.throws(()=>splitUtterance(base,empty(),"u",5,1,[children[0],children[0]]));
  assert.throws(()=>splitUtterance(base,empty(),"u",5,1,children,[["foreign"],[]]));
});
test("user cut time is exact microseconds, not inferred word timing",()=>{
  assert.equal(splitPosition(1_000_000,3_000_000,"0.000001"),1_000_001);
  for(const s of ["","1e0","1.0000001","-1","0","2"])assert.throws(()=>splitPosition(1_000_000,3_000_000,s));
  assert.deepEqual(textPieces("か\u3099👨‍👩‍👧‍👦"),["か\u3099","👨‍👩‍👧‍👦"]);
});
test("search and speaker filter combine over all effective split portions",()=>{
  const p=splitUtterance(base,empty(),"u",5,1,children,[["a"],[]]);
  const view=projectTranscript(base,p);
  assert.deepEqual(filterUtterances(view,"unknown","").map(u=>u.id),[children[1],"v"]);
  assert.deepEqual(filterUtterances(view,"a","原").map(u=>u.id),[children[0]]);
  assert.equal(filterUtterances(view,"a","未確認").length,0);
  assert.equal(filterUtterances(view,""," 文 ").length,1);
});
test("speaker filter and counts use only the main speaker: others in an overlap are not counted",()=>{
  const b=structuredClone(base);
  b.utterances.push({id:"w",startUs:20,endUs:30,recognizedText:"三人",effectiveText:"三人",attributionState:"overlap",speakerIds:["c","a","b"]});
  b.utterances.push({id:"x",startUs:30,endUs:40,recognizedText:"単独",effectiveText:"単独",attributionState:"assigned",speakerIds:["b"]});
  const ids=(speaker:string)=>filterUtterances(b,speaker,"").map(u=>u.id);
  assert.deepEqual([ids("a"),ids("b"),ids("c")],[["u"],["x"],["w"]]);
  assert.deepEqual(ids("unknown"),["v"]);
  assert.deepEqual(ids(""),["u","v","w","x"]);
  // 検索語とは今までどおり重ねて絞る。
  assert.deepEqual(filterUtterances(b,"b","三人"),[]);
  assert.deepEqual(filterUtterances(b,"c","三人").map(u=>u.id),["w"]);
  // 発言数に使う話者は、絞り込みと同じ決め方（先頭、いなければ話者不明）。
  const counts=speakerUtteranceCounts(b.utterances);
  assert.deepEqual([...counts].sort(),[["a",1],["b",1],["c",1],["unknown",1]]);
  assert.equal(speakerUtteranceCounts([]).size,0);
  // 絞り込みの後の発言数は、そのまま話者一覧の数に一致する。
  for(const [speaker,count] of counts)assert.equal(filterUtterances(b,speaker,"").length,count);
});
test("the main speaker for filtering follows the ranked order, so a longer speaker is counted and the shorter one is not",()=>{
  const b=structuredClone(base);b.speakerShares={u:[{speakerId:"a",durationUs:3},{speakerId:"b",durationUs:7}]};
  const view=projectTranscript(b,null);
  assert.deepEqual(filterUtterances(view,"b","").map(u=>u.id),["u"]);
  assert.deepEqual(filterUtterances(view,"a","").map(u=>u.id),[]);
  // 統合しても、統合先の話した時間で決まるメインの話者で数える。
  const merged={...empty(),speaker_merges:[{source_id:"b",target_id:"a"}]};
  const afterMerge=projectTranscript(b,merged);
  assert.deepEqual(afterMerge.utterances[0].speakerIds,["a"]);
  assert.deepEqual(filterUtterances(afterMerge,"a","").map(u=>u.id),["u"]);
  assert.deepEqual(filterUtterances(afterMerge,"b","").map(u=>u.id),[]);
});
test("current serialization includes explicit empty arrays",()=>{
  assert.equal(JSON.stringify(canonicalPayload({...empty(),manual_speakers:[],speaker_merges:[]})),JSON.stringify(empty()));
});
test("merge keeps text time originals and deduplicates overlap; unknown stays unknown",()=>{
  const old=structuredClone(base), p=mergeSpeaker(base,empty(),"b","a"),view=projectTranscript(base,p);
  assert.deepEqual(base,old); assert.deepEqual(view.utterances[0].speakerIds,["a"]);
  assert.equal(view.utterances[0].effectiveText,"原文"); assert.equal(view.utterances[0].endUs,10);
  assert.equal(view.utterances[1].attributionState,"unknown");
  assert.deepEqual(activeSpeakers(view,p).map(s=>s.id),["a","c"]);
  assert.equal(view.speakers.length,3); // inferred segment labels remain available
});
test("successive merges flatten provenance and reject hidden/cyclic targets",()=>{
  const first=mergeSpeaker(base,empty(),"b","a"),second=mergeSpeaker(base,first,"a","c");
  assert.deepEqual(second.speaker_merges,[{source_id:"a",target_id:"c"},{source_id:"b",target_id:"c"}]);
  assert.deepEqual(projectTranscript(base,second).utterances[0].speakerIds,["c"]);
  assert.throws(()=>mergeSpeaker(base,second,"c","a")); assert.throws(()=>mergeSpeaker(base,empty(),"a","a"));
});
test("new speaker assignment replaces only chosen effective assignments and keeps edits",()=>{
  const p=empty();p.utterances.push({utterance_id:"u",effective_text:"修正済み",speaker_ids:["a","b"]});
  const added=addSpeaker(base,p,manual,"田中","u"),view=projectTranscript(base,added);
  assert.equal(added.schema_version,4); assert.equal(view.speakers[3].displayName,"田中");
  assert.deepEqual(view.utterances[0].speakerIds,[manual]); assert.equal(view.utterances[0].effectiveText,"修正済み");
  assert.deepEqual(view.utterances[1],base.utterances[1]); assert.equal(p.schema_version,4);
  assert.throws(()=>addSpeaker(base,p,manual,"田中","bad"));
  assert.throws(()=>addSpeaker(base,added,manual,"重複"));
});
test("bulk assignments cover all selected pages and preserve every text",()=>{
  const p=addSpeaker(base,empty(),manual,"新話者");
  const changed=assignSpeakers(base,p,["u","v"],[manual]);
  assert.deepEqual(projectTranscript(base,changed).utterances.map(u=>u.speakerIds),[[manual],[manual]]);
  assert.deepEqual(projectTranscript(base,changed).utterances.map(u=>u.effectiveText),["原文","未確認"]);
  assert.deepEqual(projectTranscript(base,assignSpeakers(base,changed,["u"],[])).utterances[0].speakerIds,[]);
  assert.throws(()=>assignSpeakers(base,p,["bad"],[])); assert.throws(()=>assignSpeakers(base,p,["u"],["foreign"]));
});

test('identification evidence follows its original assignment and window, preserving text-only edits',()=>{
  const b=structuredClone(base);b.utterances[0].speakerIds=['a'];b.utterances[0].attributionState='assigned';
  b.utterances[0].speakerIdentification={similarityMilli:530,runnerUpMilli:200,needsReview:true,reason:'nearest_below_threshold'};
  const text=empty();text.utterances=[{utterance_id:'u',effective_text:'本文の修正',speaker_ids:['a']}];
  assert.deepEqual(projectTranscript(b,text).utterances[0].speakerIdentification,b.utterances[0].speakerIdentification);
  text.utterances[0].speaker_ids=['b'];assert.equal(projectTranscript(b,text).utterances[0].speakerIdentification,undefined);
  text.utterances[0].speaker_ids=[];assert.equal(projectTranscript(b,text).utterances[0].speakerIdentification,undefined);
  const split=splitUtterance(b,empty(),'u',5,1,children,[['a'],['a']]);
  assert.ok(projectTranscript(b,split).utterances.filter(u=>u.sourceUtteranceId).every(u=>!u.speakerIdentification));
});
test("main speaker is the one who spoke longest, ties keep the stored order and unknown times are not guessed",()=>{
  const b=structuredClone(base);b.speakerShares={u:[{speakerId:"a",durationUs:3},{speakerId:"b",durationUs:7}]};
  const [u,v]=projectTranscript(b,null).utterances;
  assert.deepEqual(u.speakerIds,["b","a"]);
  assert.deepEqual(u.speakerTimes,[{id:"b",us:7},{id:"a",us:3}]);
  assert.equal(v,b.utterances[1]);
  assert.equal(b.utterances[0].speakerIds.join(),"a,b");
  b.speakerShares.u=[{speakerId:"a",durationUs:5},{speakerId:"b",durationUs:5}];
  assert.deepEqual(projectTranscript(b,null).utterances[0].speakerIds,["a","b"]);
  b.speakerShares.u=[];
  assert.equal(projectTranscript(b,null).utterances[0].speakerTimes,undefined);
  delete b.speakerShares;
  assert.equal(projectTranscript(b,null),b);
});
test("a draft keeps the main speaker first: merged speakers add up and manual choices are not dropped",()=>{
  const b=structuredClone(base);b.utterances[0].speakerIds=["a","b","c"];
  b.speakerShares={u:[{speakerId:"a",durationUs:4},{speakerId:"b",durationUs:3},{speakerId:"c",durationUs:5}]};
  const merged={...empty(),speaker_merges:[{source_id:"a",target_id:"b"}]};
  assert.deepEqual(projectTranscript(b,merged).utterances[0].speakerIds,["b","c"]);
  assert.deepEqual(projectTranscript(b,merged).utterances[0].speakerTimes,[{id:"b",us:7},{id:"c",us:5}]);
  // 手で付けた話者は外さず、話した時間が分かる話者を先頭にする。
  const edited={...empty(),utterances:[{utterance_id:"u",effective_text:"原文",speaker_ids:["a","c","b"]}]};
  const row=projectTranscript(b,edited).utterances[0];
  assert.deepEqual([...row.speakerIds].sort(),["a","b","c"]);
  assert.equal(row.speakerIds[0],"c");
  // 話者区間に現れない話者だけを手で付けた発言は、並びを変えない。
  const unrelated={...empty(),utterances:[{utterance_id:"u",effective_text:"原文",speaker_ids:["x","y"]}]};
  assert.deepEqual(projectTranscript(b,unrelated).utterances[0].speakerIds,["x","y"]);
  // 下書きに触れていない発言は、保存済みの並びのまま。
  assert.deepEqual(projectTranscript(b,{...empty(),utterances:[{utterance_id:"v",effective_text:"未確認",speaker_ids:[]}]}).utterances[0].speakerIds,["c","a","b"]);
});
const marked=(text:string,query:string)=>searchHighlights(text,searchTerm(query)).map(([start,end])=>text.slice(start,end));
test("search highlights every occurrence, ignoring case and surrounding spaces, without overlaps",()=>{
  assert.deepEqual(searchHighlights("Pump と PUMP と pump",searchTerm("  pUmP ")),[[0,4],[7,11],[14,18]]);
  assert.deepEqual(marked("Pump と PUMP と pump","pump"),["Pump","PUMP","pump"]);
  assert.deepEqual(searchHighlights("aaaaa",searchTerm("aa")),[[0,2],[2,4]]);
  assert.deepEqual(searchHighlights("本文",searchTerm("")),[]);
  assert.deepEqual(searchHighlights("本文 ",searchTerm("   ")),[]);
  assert.deepEqual(searchHighlights("本文",searchTerm("別")),[]);
  assert.deepEqual(searchHighlights("次の点検日は来週。点検します。",searchTerm("点検")),[[2,4],[9,11]]);
  assert.deepEqual(marked("👨‍👩‍👧の点検😀点検","点検"),["点検","点検"]);
});
test("search highlights stay on the original characters when lowercasing changes the length",()=>{
  // "İ" は小文字にすると2文字分になる。後ろの当たりがずれないこと。
  assert.equal("İ".toLocaleLowerCase("en").length,2);
  assert.deepEqual(marked("İİ Pump の点検 İstanbul","pump"),["Pump"]);
  assert.deepEqual(marked("İİ Pump の点検 İstanbul","点検"),["点検"]);
  assert.deepEqual(marked("İstanbul","İst"),["İst"]);
  // 1文字の途中に当たる場合は、その文字全体を1回だけ囲む。
  assert.deepEqual(marked("xİx","i"),["İ"]);
  assert.deepEqual(marked("İi","i"),["İ","i"]);
});
test("highlighting and filtering follow the same matching rule",()=>{
  const b=structuredClone(base);
  b.utterances[0].effectiveText="İ の Report";b.utterances[1].effectiveText="報告 REPORT";
  for(const query of [""," report ","報告","İ","i","ない"]){
    const hits=b.utterances.filter(u=>searchHighlights(u.effectiveText,searchTerm(query)).length>0).map(u=>u.id);
    assert.deepEqual(filterUtterances(b,"",query).map(u=>u.id),searchTerm(query)?hits:["u","v"],query);
  }
});
