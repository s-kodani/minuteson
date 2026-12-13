import type { CSSProperties } from "react";
import { speakerPalette,speakerTone } from "./speaker-colors";
import { InfoPopover } from "./info-popover";

export function SpeakerLabel({meetingId,speakerId,colorKey=speakerId,name,unconfirmed=false}: {meetingId:string;speakerId:string;colorKey?:string;name:string;unconfirmed?:boolean}) {
  const tone=speakerTone(meetingId,colorKey),colors=speakerPalette[tone];
  const style={"--speaker-light-fg":colors[0],"--speaker-light-bg":colors[1],"--speaker-dark-fg":colors[2],"--speaker-dark-bg":colors[3]} as CSSProperties;
  return <span className="speaker-label" data-speaker-id={speakerId} data-speaker-tone={tone} style={style}><span className="speaker-avatar" aria-hidden="true">{Array.from(name)[0] || "?"}</span><span>{name}</span>{unconfirmed&&<small className="speaker-unset">名前未設定</small>}</span>;
}

type SpeakerRef={id:string;label:string;displayName:string|null};
type SpeakerTime={id:string;us:number};

// 発言の中で話した割合。話した時間が分からないときは null。
function shareText(us:number,total:number):string|null {
  if(total<=0)return null;
  const percent=Math.round(us/total*100);
  return `${us>0&&percent<1?"<1":percent}%`;
}

// The caller supplies the already validated source snapshot. Never consult
// current analysis or alias a frozen/estimated ID to a merged person here.
// 先頭の話者がメイン。ほかの話者は「+N人」にまとめ、名前と割合は押す・乗せると見える。
export function SpeakerLabels({meetingId,speakerIds,speakers,colorKeys,times,hideUnknown=false}: {hideUnknown?:boolean;meetingId:string;speakerIds:readonly string[];speakers:readonly SpeakerRef[];colorKeys?:Readonly<Record<string,string>>;times?:readonly SpeakerTime[]}) {
  if(hideUnknown&&!speakerIds.length)return null;
  const label=(id:string)=>{
    const speaker=speakers.find(value=>value.id===id);
    return speaker?<SpeakerLabel key={id} meetingId={meetingId} speakerId={id} colorKey={colorKeys?.[id]} name={speaker.displayName||speaker.label} unconfirmed={!speaker.displayName}/>:<span key={id}>話者不明</span>;
  };
  const [main,...others]=speakerIds;
  const total=(times??[]).reduce((sum,item)=>sum+item.us,0);
  return <span className="assigned-speakers" aria-label="発言の話者">{main===undefined?<span>話者不明</span>:label(main)}
    {others.length>0&&<span className="other-speakers"><InfoPopover label="この発言の話者" lazy maxWidth={300} popupClassName="speaker-share-popover" triggerText={`+${others.length}人`} triggerLabel={`ほか${others.length}人の話者と割合を表示`}>
      <ul className="speaker-share-list">{speakerIds.map(id=>{
        const ratio=shareText(times?.find(item=>item.id===id)?.us??0,total);
        return <li key={id}>{label(id)}{ratio&&<span className="speaker-share-ratio">{ratio}</span>}</li>;
      })}</ul></InfoPopover></span>}</span>;
}
