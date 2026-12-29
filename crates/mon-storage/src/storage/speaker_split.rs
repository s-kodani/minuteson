//! 作成中の解析版で、話者が途中で交代した発言を分ける。
//!
//! 話者分離の候補の保存、編集中の本文への反映、文字起こしの再生成での割当て直しで使う。
//! 分ける位置の規則は [`mon_core::speaker_split`] にある。本文の文字は変えない。
use super::*;
use mon_core::{char_times::CharTimes, speaker_share, speaker_split::Part};
use rusqlite::Transaction;
use std::collections::{BTreeSet, HashMap};

struct Row {
    id: String,
    track: String,
    start: i64,
    end: i64,
    text: String,
    times: Vec<u8>,
}

struct Split {
    row: Row,
    times: CharTimes,
    parts: Vec<Part>,
}

/// 話者の割当てを終えた作成中の版の発言を分ける。`manual` は、人が話者を決めた発言の由来。
///
/// 分けるのは、文字ごとの時刻があり、複数の話者を自動で付けた発言だけ。本文を編集した
/// 発言と、人が話者を決めた発言は、そのまま残す。
pub(super) fn apply(
    tx: &Transaction<'_>,
    analysis: &str,
    manual: &BTreeSet<String>,
) -> Result<(), String> {
    let err = |error: rusqlite::Error| error.to_string();
    let rows = {
        let mut query = tx
            .prepare(
                "SELECT u.id,u.lineage_id,u.track_id,u.start_us,u.end_us,u.recognized_text,u.char_times
                 FROM utterances u
                 WHERE u.analysis_revision_id=?1 AND u.attribution_state='overlap'
                   AND u.char_times IS NOT NULL AND u.effective_text=u.recognized_text
                   AND NOT EXISTS(SELECT 1 FROM utterance_speakers s
                     WHERE s.analysis_revision_id=u.analysis_revision_id AND s.utterance_id=u.id
                       AND s.assignment_source='manual')
                 ORDER BY u.sequence",
            )
            .map_err(err)?;
        let rows = query
            .query_map([analysis], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    Row {
                        id: r.get(0)?,
                        track: r.get(2)?,
                        start: r.get(3)?,
                        end: r.get(4)?,
                        text: r.get(5)?,
                        times: r.get(6)?,
                    },
                ))
            })
            .map_err(err)?;
        rows.filter(|row| !matches!(row, Ok((lineage, _)) if manual.contains(lineage)))
            .map(|row| row.map(|(_, row)| row))
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?
    };
    if rows.is_empty() {
        return Ok(());
    }
    let turns = turns(tx, analysis)?;
    // 開始の順に並ぶ区間のうち、発言と重なるものだけを見る。
    let near = |row: &Row| -> Vec<(String, i64, i64)> {
        let Some(track) = turns.get(&row.track) else {
            return Vec::new();
        };
        track[..track.partition_point(|turn| turn.1 < row.end)]
            .iter()
            .filter(|turn| turn.2 > row.start)
            .cloned()
            .collect()
    };
    let splits: Vec<_> = rows
        .into_iter()
        .filter_map(|row| {
            let times = CharTimes::decode(&row.times, &row.text)?;
            let parts =
                mon_core::speaker_split::split(&row.text, &times, &near(&row), row.start, row.end);
            (!parts.is_empty()).then_some(Split { row, times, parts })
        })
        .collect();
    if splits.is_empty() {
        return Ok(());
    }
    let order: Vec<String> = tx
        .prepare("SELECT id FROM utterances WHERE analysis_revision_id=?1 ORDER BY sequence,id")
        .map_err(err)?
        .query_map([analysis], |r| r.get(0))
        .map_err(err)?
        .collect::<Result<_, _>>()
        .map_err(err)?;
    let added: usize = splits.iter().map(|split| split.parts.len() - 1).sum();
    // 下書きの分割と同じ上限。超える会議は分けずに残す。
    if order.len() + added > 100_000 {
        return Ok(());
    }
    // 順番は版の中で重ならないので、いったん後ろへずらしてから振り直す。
    tx.execute(
        "UPDATE utterances SET sequence=sequence+1000000000 WHERE analysis_revision_id=?1",
        [analysis],
    )
    .map_err(err)?;
    let mut renumber = tx
        .prepare("UPDATE utterances SET sequence=?1 WHERE id=?2 AND analysis_revision_id=?3")
        .map_err(err)?;
    let mut insert = tx
        .prepare(
            "INSERT INTO utterances(id,meeting_id,analysis_revision_id,track_id,lineage_id,sequence,start_us,end_us,recognized_text,effective_text,attribution_state,confidence,char_times)
             SELECT ?1,meeting_id,analysis_revision_id,track_id,?1,?2,?3,?4,?5,?5,?6,confidence,?7
             FROM utterances WHERE id=?8 AND analysis_revision_id=?9",
        )
        .map_err(err)?;
    let mut assign = tx
        .prepare("INSERT INTO utterance_speakers(utterance_id,speaker_id,analysis_revision_id,role,assignment_source) VALUES(?1,?2,?3,?4,'inferred')")
        .map_err(err)?;
    let mut splits = splits.into_iter().peekable();
    let mut sequence = 0_i64;
    for id in order {
        let Some(split) = splits.next_if(|split| split.row.id == id) else {
            renumber
                .execute(params![sequence, id, analysis])
                .map_err(err)?;
            sequence += 1;
            continue;
        };
        let near = near(&split.row);
        for part in &split.parts {
            let spoken =
                speaker_share::speaking_us(near.iter().cloned(), part.start_us, part.end_us);
            let speakers = speaker_share::assign_by_speaking(spoken.into_iter().collect());
            let new_id = Uuid::new_v4().to_string();
            let state = match speakers.len() {
                0 => "unknown",
                1 => "assigned",
                _ => "overlap",
            };
            let times = split
                .times
                .part(part.letters.clone(), part.start_us - split.row.start)
                .encode();
            insert
                .execute(params![
                    new_id,
                    sequence,
                    part.start_us,
                    part.end_us,
                    &split.row.text[part.text.clone()],
                    state,
                    times,
                    id,
                    analysis
                ])
                .map_err(err)?;
            for (index, speaker) in speakers.iter().enumerate() {
                let role = if index == 0 { "primary" } else { "overlap" };
                assign
                    .execute(params![new_id, speaker, analysis, role])
                    .map_err(err)?;
            }
            sequence += 1;
        }
        for table in [
            "DELETE FROM utterance_speakers WHERE utterance_id=?1 AND analysis_revision_id=?2",
            "DELETE FROM utterances WHERE id=?1 AND analysis_revision_id=?2",
        ] {
            tx.execute(table, params![id, analysis]).map_err(err)?;
        }
    }
    Ok(())
}

/// トラックごとの、話者の付いた区間（話者・開始・終了）。
fn turns(
    tx: &Transaction<'_>,
    analysis: &str,
) -> Result<HashMap<String, Vec<(String, i64, i64)>>, String> {
    let mut query = tx
        .prepare("SELECT track_id,speaker_id,start_us,end_us FROM speaker_segments WHERE analysis_revision_id=?1 AND speaker_id IS NOT NULL ORDER BY start_us,end_us,id")
        .map_err(|e| e.to_string())?;
    let rows = query
        .query_map([analysis], |r| {
            Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })
        .map_err(|e| e.to_string())?;
    let mut result: HashMap<String, Vec<_>> = HashMap::new();
    for row in rows {
        let (track, turn) = row.map_err(|e| e.to_string())?;
        result.entry(track).or_default().push(turn);
    }
    Ok(result)
}

/// 統合する発言（開始時刻・本文・時刻の順）の時刻をつなぐ。時刻のない発言があればなし。
pub(super) fn joined(rows: &[(i64, String, Option<Vec<u8>>)]) -> Option<Vec<u8>> {
    let first = rows.first()?.0;
    let parts = rows
        .iter()
        .map(|(start, text, times)| {
            Some((start - first, CharTimes::decode(times.as_ref()?, text)?))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(CharTimes::joined(&parts)?.encode())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mon_core::char_times::TimeSource;

    const S: i64 = 1_000_000;

    /// 話者Aが0〜3秒、話者Bが3〜6秒に話した、作成中の版。
    fn database() -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        initialize_database(&mut db).unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
             INSERT INTO meetings(id,title,source_type,lifecycle,created_at,updated_at) VALUES('m','m','recording','draft',0,0);
             INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,created_at,updated_at) VALUES('s','m','recording','system','{}','s',0,0);
             INSERT INTO audio_tracks(id,meeting_id,session_id,kind,format,sample_rate,channels,state,created_at,updated_at) VALUES('t','m','s','processed','wav',16000,1,'ready',0,0);",
        )
        .unwrap();
        db.execute("INSERT INTO analysis_revisions(id,meeting_id,revision_no,origin,publication_state,audio_manifest_hash,profile_snapshot_json,config_json,content_hash,schema_version,created_at) VALUES('v','m',1,'engine','building',?1,'{}','{}',?1,1,0)", ["0".repeat(64)]).unwrap();
        for (speaker, start, end) in [("a", 0, 3 * S), ("b", 3 * S, 6 * S)] {
            db.execute("INSERT INTO speakers(id,analysis_revision_id,lineage_id,label,input_scope,identification_state,created_at) VALUES(?1,'v',?1,?1,'all','unknown',0)", [speaker]).unwrap();
            db.execute("INSERT INTO speaker_segments(id,meeting_id,analysis_revision_id,track_id,speaker_id,start_us,end_us) VALUES(?1,'m','v','t',?1,?2,?3)", params![speaker, start, end]).unwrap();
        }
        db
    }

    fn times(text: &str) -> Vec<u8> {
        let letters: Vec<_> = text.chars().map(String::from).collect();
        let tokens = letters
            .iter()
            .enumerate()
            .map(|(i, c)| (i as i64 * S / 2, c.as_str()));
        CharTimes::from_tokens(TimeSource::SenseVoice, text, tokens)
            .unwrap()
            .encode()
    }

    /// 0〜6秒の発言を、話者A・Bの両方を付けて加える。
    fn utterance(db: &Connection, id: &str, sequence: i64, source: &str, edited: bool) {
        let text = "そうですね。はいわかりま";
        let effective = if edited { "直した本文" } else { text };
        db.execute("INSERT INTO utterances(id,meeting_id,analysis_revision_id,track_id,lineage_id,sequence,start_us,end_us,recognized_text,effective_text,attribution_state,confidence,char_times) VALUES(?1,'m','v','t',?1,?2,0,?3,?4,?5,'overlap',0.5,?6)", params![id, sequence, 6 * S, text, effective, times(text)]).unwrap();
        for (speaker, role) in [("a", "primary"), ("b", "overlap")] {
            db.execute(
                "INSERT INTO utterance_speakers VALUES(?1,?2,'v',?3,?4)",
                params![id, speaker, role, source],
            )
            .unwrap();
        }
    }

    type View = (i64, String, i64, i64, String, Option<String>);
    fn view(db: &Connection) -> Vec<View> {
        db.prepare("SELECT sequence,effective_text,start_us,end_us,attribution_state,(SELECT group_concat(speaker_id) FROM utterance_speakers s WHERE s.utterance_id=u.id) FROM utterances u ORDER BY sequence")
            .unwrap()
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn run(db: &mut Connection, manual: &[&str]) {
        let tx = db.transaction().unwrap();
        let manual = manual.iter().map(|id| id.to_string()).collect();
        apply(&tx, "v", &manual).unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn an_utterance_with_two_speakers_becomes_one_utterance_for_each() {
        let mut db = database();
        utterance(&db, "u1", 0, "inferred", false);
        utterance(&db, "u2", 1, "inferred", false);
        run(&mut db, &[]);
        let half = |sequence, text: &str, start, end, speaker: &str| {
            (
                sequence,
                text.to_string(),
                start,
                end,
                "assigned".to_string(),
                Some(speaker.to_string()),
            )
        };
        let expected = vec![
            half(0, "そうですね。", 0, 3 * S, "a"),
            half(1, "はいわかりま", 3 * S, 6 * S, "b"),
            half(2, "そうですね。", 0, 3 * S, "a"),
            half(3, "はいわかりま", 3 * S, 6 * S, "b"),
        ];
        assert_eq!(view(&db), expected);
        // 分けた発言も時刻を持ち、つなぎ直すと元の時刻に戻る。
        let rows: Vec<(i64, String, Option<Vec<u8>>)> = db
            .prepare("SELECT start_us,recognized_text,char_times FROM utterances ORDER BY sequence LIMIT 2")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(joined(&rows), Some(times("そうですね。はいわかりま")));
        let without = [rows[0].clone(), (rows[1].0, rows[1].1.clone(), None)];
        assert_eq!(joined(&without), None);
        // もう分ける所はない。
        run(&mut db, &[]);
        assert_eq!(view(&db), expected);
    }

    #[test]
    fn edited_manual_and_untimed_utterances_are_kept_whole() {
        let mut db = database();
        utterance(&db, "edited", 0, "inferred", true);
        utterance(&db, "assigned", 1, "manual", false);
        utterance(&db, "lineage", 2, "inferred", false);
        utterance(&db, "untimed", 3, "inferred", false);
        utterance(&db, "damaged", 4, "inferred", false);
        db.execute_batch(
            "UPDATE utterances SET char_times=NULL WHERE id='untimed';
             UPDATE utterances SET char_times=x'0102' WHERE id='damaged';",
        )
        .unwrap();
        let before = view(&db);
        run(&mut db, &["lineage"]);
        assert_eq!(view(&db), before);
    }
}
