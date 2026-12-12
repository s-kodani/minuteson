export interface Credit { name:string; version:string; license:string; sources:string[] }

/** 「依存ライブラリ」の一覧にまとめる。主要な利用技術（実行エンジン等）も依存ライブラリとして並べる。
 * 並び順はバックエンドの依存ライブラリと同じ（名前、同名なら版のバイト順）に合わせ、名前順に混ぜる。
 * 同じ名前と版は1つにまとめ、依存ライブラリ側の項目を残して出典だけを補う。 */
export function mergeCredits(dependencies:Credit[], technologies:Credit[]):Credit[] {
  const merged=new Map<string,Credit>();
  for(const entry of [...dependencies,...technologies]){
    const key=JSON.stringify([entry.name,entry.version]), existing=merged.get(key);
    if(!existing)merged.set(key,{...entry,sources:[...new Set(entry.sources)]});
    else existing.sources=[...new Set([...existing.sources,...entry.sources])];
  }
  const compare=(a:string,b:string)=>a<b?-1:a>b?1:0;
  return [...merged.values()].sort((a,b)=>compare(a.name,b.name)||compare(a.version,b.version));
}
