//! 工程の結果を現在の本文へ公開する版の作成。文字起こしと話者分離は別々の工程で、
//! 話者分離を反映した会議の文字起こしは、保存済みの話者の区間と名前を引き継ぐ。
use super::super::minutes_input::{
    apply_edits, copy_snapshot_as, current_working, lineage_map, working_hash, SnapshotUse,
};
use super::super::speaker_shares::SpeakerSpans;
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(in crate::storage) const SPEAKERS_SEPARATED_SQL: &str = "SELECT EXISTS(SELECT 1 FROM analysis_revisions v
         WHERE v.meeting_id=?1 AND v.publication_state='committed' AND (
           COALESCE(json_extract(v.config_json,'$.diarization'),'pending')!='pending'
           OR EXISTS(SELECT 1 FROM analysis_content_removals r WHERE r.analysis_id=v.id AND r.speakers_separated=1)
           OR EXISTS(SELECT 1 FROM speaker_segments s WHERE s.analysis_revision_id=v.id)
           OR EXISTS(SELECT 1 FROM utterances u CROSS JOIN utterance_speakers a
                     ON a.utterance_id=u.id AND a.analysis_revision_id=u.analysis_revision_id
                     WHERE u.analysis_revision_id=v.id AND a.assignment_source='inferred')))";

pub(in crate::storage) const UNUSED_SPEAKERS_SQL: &str = "SELECT id,lineage_id,identification_state FROM speakers s WHERE analysis_revision_id=?1 AND NOT EXISTS(SELECT 1 FROM utterances u CROSS JOIN utterance_speakers a ON a.utterance_id=u.id AND a.analysis_revision_id=u.analysis_revision_id WHERE u.analysis_revision_id=s.analysis_revision_id AND a.speaker_id=s.id)";

/// 会議の文字起こしに話者分離を反映したことがあるか。以前の版で作った会議は反映済みになる。
/// 手で設定した話者（manual）だけでは反映済みにしない。
pub(in crate::storage) fn speakers_separated(
    db: &Connection,
    meeting: &str,
) -> Result<bool, String> {
    db.query_row(SPEAKERS_SEPARATED_SQL, params![meeting], |row| row.get(0))
        .map_err(|e| e.to_string())
}

#[derive(Clone)]
struct Turn {
    track: String,
    speaker: Option<String>,
    start: i64,
    end: i64,
    overlap: Option<String>,
    confidence: Option<f64>,
}

fn turns(db: &Connection, analysis: &str) -> Result<Vec<Turn>, String> {
    let mut query = db
        .prepare("SELECT track_id,speaker_id,start_us,end_us,overlap_group_id,confidence FROM speaker_segments WHERE analysis_revision_id=?1 ORDER BY start_us,end_us,id LIMIT 500001")
        .map_err(|e| e.to_string())?;
    let result = query
        .query_map([analysis], |r| {
            Ok(Turn {
                track: r.get(0)?,
                speaker: r.get(1)?,
                start: r.get(2)?,
                end: r.get(3)?,
                overlap: r.get(4)?,
                confidence: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if result.len() > 500_000 {
        return Err("話者区間の件数が大きすぎます".into());
    }
    Ok(result)
}

/// 回復していない欠損（音声・開始・終了）。
type Gap = (String, i64, i64);
fn unrecovered_gaps(db: &Connection, meeting: &str) -> Result<Vec<Gap>, String> {
    let mut query = db
        .prepare("SELECT g.track_id,g.start_us,g.end_us FROM audio_gaps g JOIN audio_tracks t ON t.id=g.track_id WHERE t.meeting_id=?1 AND g.recovered=0")
        .map_err(|e| e.to_string())?;
    let result = query
        .query_map([meeting], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    Ok(result)
}

/// 話者の付いた区間を、音声と話者ごとにまとめる。発言ごとに全部の区間を調べないために使う。
fn spoken_spans(turns: &[Turn]) -> SpeakerSpans {
    SpeakerSpans::new(turns.iter().filter_map(|turn| {
        let speaker = turn.speaker.clone()?;
        Some((turn.track.clone(), speaker, turn.start, turn.end))
    }))
}

/// 話者分離と同じく、発言と同じ音声で正の長さだけ重なる話者を割り当てる。
/// 回復していない欠損にかかる発言は割り当てない。
fn overlapping(
    gaps: &[Gap],
    spans: &SpeakerSpans,
    track: &str,
    start: i64,
    end: i64,
) -> Vec<String> {
    if gaps
        .iter()
        .any(|(gap, from, to)| gap == track && *from < end && *to > start)
    {
        return Vec::new();
    }
    // 話した時間の長い順にし、ごく短い話者は付けない（先頭がメインの話者）。
    let spoken = spans
        .durations(track, start, end)
        .into_iter()
        .map(|share| (share.speaker_id, share.duration_us));
    mon_core::speaker_share::assign_by_speaking(spoken.collect())
}

fn assign(
    db: &Connection,
    analysis: &str,
    utterance: &str,
    speakers: &[String],
    source: &str,
) -> Result<(), String> {
    for (index, speaker) in speakers.iter().enumerate() {
        db.prepare_cached("INSERT INTO utterance_speakers(utterance_id,speaker_id,analysis_revision_id,role,assignment_source) VALUES(?1,?2,?3,?4,?5)")
            .and_then(|mut insert| insert.execute(params![utterance, speaker, analysis, if index == 0 { "primary" } else { "overlap" }, source]))
            .map_err(|e| e.to_string())?;
    }
    let state = match speakers.len() {
        0 => "unknown",
        1 => "assigned",
        _ => "overlap",
    };
    db.prepare_cached(
        "UPDATE utterances SET attribution_state=?1 WHERE id=?2 AND analysis_revision_id=?3",
    )
    .and_then(|mut update| update.execute(params![state, utterance, analysis]))
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn insert_turn(
    db: &Connection,
    meeting: &str,
    analysis: &str,
    turn: &Turn,
    track: &str,
    speaker: Option<&String>,
) -> Result<(), String> {
    db.prepare_cached("INSERT INTO speaker_segments(id,meeting_id,analysis_revision_id,track_id,speaker_id,start_us,end_us,overlap_group_id,confidence) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)")
        .and_then(|mut insert| insert.execute(params![Uuid::new_v4().to_string(), meeting, analysis, track, speaker, turn.start, turn.end, turn.overlap, turn.confidence]))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// 作成中の版の行（発言ID・由来・音声・開始・終了）。
type Row = (String, String, String, i64, i64);
fn rows(db: &Connection, analysis: &str) -> Result<Vec<Row>, String> {
    let mut query = db
        .prepare("SELECT id,lineage_id,track_id,start_us,end_us FROM utterances WHERE analysis_revision_id=?1 ORDER BY sequence,id")
        .map_err(|e| e.to_string())?;
    let result = query
        .query_map([analysis], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    Ok(result)
}

fn config(db: &Connection, analysis: &str) -> Result<serde_json::Value, String> {
    let text: String = db
        .query_row(
            "SELECT config_json FROM analysis_revisions WHERE id=?1",
            [analysis],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn save_config(
    db: &Connection,
    analysis: &str,
    mut value: serde_json::Value,
) -> Result<(), String> {
    // 公開する版はジョブの固定入力ではないため、固定入力の由来は持たせない。
    value
        .as_object_mut()
        .ok_or("解析設定が不正です")?
        .remove("inputSnapshot");
    if value.to_string().len() > 2 * 1024 * 1024 {
        return Err("話者の由来情報が大きすぎます".into());
    }
    db.execute(
        "UPDATE analysis_revisions SET config_json=?1 WHERE id=?2 AND publication_state='building'",
        params![value.to_string(), analysis],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn content(
    tx: &Transaction<'_>,
    meeting: &str,
    analysis: &str,
) -> Result<super::super::AnalysisView, String> {
    let hash: String = tx
        .query_row(
            "SELECT content_hash FROM analysis_revisions WHERE id=?1 AND meeting_id=?2",
            params![analysis, meeting],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    super::super::analysis::read_stored_analysis_content(tx, meeting, analysis, &hash)
}

/// 再生成した文字起こしの候補に、現在の本文の話者の区間と名前で話者を割り当てた版を作る。
/// 本文と発言ごとの話者の修正は、再生成で置き換える。
pub(super) fn reassign_saved_speakers(
    tx: &Transaction<'_>,
    meeting: &str,
    candidate: &str,
) -> Result<String, String> {
    let (previous, draft, title, created, started) = current_working(tx, meeting)?;
    let payload = draft.map(|d| d.payload).unwrap_or_default();
    let mut named = previous.clone();
    apply_edits(&mut named, &payload);
    let mut saved = turns(tx, &previous.id)?;
    for turn in &mut saved {
        if let Some(id) = &turn.speaker {
            turn.speaker =
                super::super::drafts::merged_assignments(&payload, std::slice::from_ref(id))
                    .into_iter()
                    .next();
        }
    }
    let mut lineages = lineage_map(tx, "speakers", &previous.id)?;
    for speaker in &payload.manual_speakers {
        lineages.insert(speaker.id.clone(), speaker.id.clone());
    }
    let used: BTreeSet<_> = saved.iter().filter_map(|t| t.speaker.clone()).collect();
    let source = content(tx, meeting, candidate)?;
    let tracks: BTreeSet<_> = source
        .utterances
        .iter()
        .map(|u| u.track_id.clone())
        .collect();
    let working = working_hash(tx, &source, &title, created, started, None)?;
    let update = |tx: &Transaction<'_>, id: &str| -> Result<(), String> {
        let mut speakers = HashMap::new();
        for speaker in named.speakers.iter().filter(|s| used.contains(&s.id)) {
            let new_id = Uuid::new_v4().to_string();
            let (scope, identification): (String, String) = tx
                .query_row(
                    "SELECT input_scope,identification_state FROM speakers WHERE id=?1 AND analysis_revision_id=?2",
                    params![speaker.id, previous.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or_else(|| ("all".into(), "manual".into()));
            let lineage = lineages.get(&speaker.id).ok_or("話者の由来がありません")?;
            tx.execute("INSERT INTO speakers(id,analysis_revision_id,lineage_id,label,display_name,input_scope,identification_state,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)", params![new_id, id, lineage, speaker.label, speaker.display_name, scope, identification, now_ms()?]).map_err(|e| e.to_string())?;
            speakers.insert(speaker.id.clone(), new_id);
        }
        // 以前の版の話者の区間は、会議音声ではなく元の音声を指す場合がある。
        let mapped: Vec<_> = saved
            .iter()
            .map(|turn| {
                let mut turn = turn.clone();
                if !tracks.contains(&turn.track) && tracks.len() == 1 {
                    turn.track = tracks.first().expect("1件の音声").clone();
                }
                turn.speaker = turn.speaker.and_then(|id| speakers.get(&id).cloned());
                turn
            })
            .collect();
        for turn in &mapped {
            insert_turn(tx, meeting, id, turn, &turn.track, turn.speaker.as_ref())?;
        }
        let gaps = unrecovered_gaps(tx, meeting)?;
        let spans = spoken_spans(&mapped);
        for (utterance, _, track, start, end) in rows(tx, id)? {
            let assigned = overlapping(&gaps, &spans, &track, start, end);
            assign(tx, id, &utterance, &assigned, "inferred")?;
        }
        super::super::speaker_split::apply(tx, id, &BTreeSet::new())?;
        save_config(tx, id, config(tx, id)?)
    };
    let copied = copy_snapshot_as(
        tx,
        &source,
        &Default::default(),
        &title,
        created,
        started,
        &working,
        None,
        SnapshotUse::Published(&update),
    )?;
    let id = copied.id().to_owned();
    super::super::transcript_consolidation::copy_voice_matches(tx, &previous, &id)?;
    Ok(id)
}

/// 話者分離の開始後に本文が編集されていた場合に、最新の本文へ話者分離の結果を反映した版を作る。
/// 手で設定した割り当てと「話者不明」にした発言は残し、それ以外の発言の話者を置き換える。
pub(super) fn merge_separated_speakers(
    tx: &Transaction<'_>,
    meeting: &str,
    candidate: &str,
) -> Result<String, String> {
    let (base, draft, title, created, started) = current_working(tx, meeting)?;
    let payload = draft.map(|d| d.payload).unwrap_or_default();
    let mut manual = super::super::speaker_assignment_update::manual_lineages(tx, &base.id)?;
    for split in &payload.utterance_splits {
        manual.extend(split.parts.iter().map(|part| part.id.clone()));
    }
    let mut source = base.clone();
    apply_edits(&mut source, &payload);
    let result = content(tx, meeting, candidate)?;
    let result_lineages = lineage_map(tx, "utterances", &result.id)?;
    let result_rows: BTreeMap<_, _> = result
        .utterances
        .iter()
        .map(|u| {
            (
                result_lineages.get(&u.id).unwrap_or(&u.id).clone(),
                u.clone(),
            )
        })
        .collect();
    let result_speakers = lineage_map(tx, "speakers", &result.id)?;
    let base_speakers = lineage_map(tx, "speakers", &base.id)?;
    let detected = turns(tx, &result.id)?;
    let working = working_hash(tx, &source, &title, created, started, Some(&payload))?;
    let update = |tx: &Transaction<'_>, id: &str| -> Result<(), String> {
        let present: HashMap<String, String> = lineage_map(tx, "speakers", id)?
            .into_iter()
            .map(|(speaker, lineage)| (lineage, speaker))
            .collect();
        let mut speakers = HashMap::new();
        let mut separated = BTreeSet::new();
        for speaker in &result.speakers {
            let lineage = result_speakers
                .get(&speaker.id)
                .ok_or("話者の由来がありません")?;
            let new_id = match present.get(lineage) {
                // 手で割り当てた話者は、現在の本文の名前を残す。
                Some(existing) => existing.clone(),
                None => {
                    let new_id = Uuid::new_v4().to_string();
                    tx.execute("INSERT INTO speakers(id,analysis_revision_id,lineage_id,label,display_name,input_scope,identification_state,created_at) SELECT ?1,?2,lineage_id,label,display_name,input_scope,identification_state,?3 FROM speakers WHERE id=?4 AND analysis_revision_id=?5", params![new_id, id, now_ms()?, speaker.id, result.id]).map_err(|e| e.to_string())?;
                    new_id
                }
            };
            separated.insert(new_id.clone());
            speakers.insert(speaker.id.clone(), new_id);
        }
        tx.execute(
            "DELETE FROM speaker_segments WHERE analysis_revision_id=?1",
            [id],
        )
        .map_err(|e| e.to_string())?;
        let mapped: Vec<_> = detected
            .iter()
            .map(|turn| {
                let mut turn = turn.clone();
                turn.speaker = turn.speaker.and_then(|id| speakers.get(&id).cloned());
                turn
            })
            .collect();
        for turn in &mapped {
            insert_turn(tx, meeting, id, turn, &turn.track, turn.speaker.as_ref())?;
        }
        let mut replaced = BTreeSet::new();
        let gaps = unrecovered_gaps(tx, meeting)?;
        let spans = spoken_spans(&mapped);
        for (utterance, lineage, track, start, end) in rows(tx, id)? {
            if manual.contains(&lineage) {
                continue;
            }
            // 自動の発言統合などで区切りが変わった発言は、話者の区間から割り当てる。
            let assigned = match result_rows
                .get(&lineage)
                .filter(|u| u.start_us == start && u.end_us == end)
            {
                Some(row) => row
                    .speaker_ids
                    .iter()
                    .filter_map(|id| speakers.get(id).cloned())
                    .collect(),
                None => overlapping(&gaps, &spans, &track, start, end),
            };
            tx.prepare_cached(
                "DELETE FROM utterance_speakers WHERE utterance_id=?1 AND analysis_revision_id=?2",
            )
            .and_then(|mut delete| delete.execute(params![utterance, id]))
            .map_err(|e| e.to_string())?;
            assign(tx, id, &utterance, &assigned, "inferred")?;
            replaced.insert(lineage);
        }
        super::super::speaker_split::apply(tx, id, &manual)?;
        // 使われなくなった以前の自動の話者と、統合した元の話者を外す。人が追加した話者は残す。
        let merged: BTreeSet<_> = payload
            .speaker_merges
            .iter()
            .map(|merge| {
                base_speakers
                    .get(&merge.source_id)
                    .unwrap_or(&merge.source_id)
                    .clone()
            })
            .collect();
        let mut query = tx.prepare(UNUSED_SPEAKERS_SQL).map_err(|e| e.to_string())?;
        let unused = query
            .query_map([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        for (speaker, _, _) in unused.iter().filter(|(speaker, lineage, identification)| {
            !separated.contains(speaker) && (identification != "manual" || merged.contains(lineage))
        }) {
            tx.execute(
                "DELETE FROM speakers WHERE id=?1 AND analysis_revision_id=?2",
                params![speaker, id],
            )
            .map_err(|e| e.to_string())?;
        }
        let current = config(tx, id)?;
        let mut value = config(tx, &result.id)?;
        for key in super::super::analysis::BODY_CONFIG_KEYS {
            if let Some(saved) = current.get(key) {
                value[key] = saved.clone();
            }
        }
        let mut identification = current["speakerIdentification"].clone();
        if let Some(entries) = identification.as_object_mut() {
            entries.retain(|lineage, _| !replaced.contains(lineage));
            value["speakerIdentification"] = identification;
        }
        let existing: BTreeSet<_> = rows(tx, id)?.into_iter().map(|row| row.1).collect();
        value["manualAssignmentLineages"] =
            serde_json::json!(manual.intersection(&existing).collect::<Vec<_>>());
        save_config(tx, id, value)
    };
    let copied = copy_snapshot_as(
        tx,
        &source,
        &payload,
        &title,
        created,
        started,
        &working,
        None,
        SnapshotUse::Published(&update),
    )?;
    let id = copied.id().to_owned();
    super::super::transcript_consolidation::copy_voice_matches(tx, &base, &id)?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::super::super::analysis::tests::{input_with_utterances, saved_meeting};
    use super::super::super::test_support::prepared_statements;
    use super::super::super::with_test_database;
    use super::*;

    fn turn(track: &str, speaker: Option<&str>, start: i64, end: i64) -> Turn {
        Turn {
            track: track.into(),
            speaker: speaker.map(Into::into),
            start,
            end,
            overlap: None,
            confidence: None,
        }
    }

    // 区間を絞っても、全部の区間を調べた場合と同じ話者を同じ順で割り当てる。
    // 長い区間に隠れた短い区間、同じ話者の重なり、同じ長さの並び、話者のない区間を含む。
    #[test]
    fn narrowed_turns_assign_the_same_speakers_as_a_full_scan() {
        let mut seed = 608_u64;
        let mut next = |limit: i64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            i64::try_from(seed >> 33).unwrap() % limit
        };
        let (mut none, mut several) = (0, 0);
        for _ in 0..40 {
            // 0.1秒の単位にそろえ、境界で接する区間と同じ長さの話者を多く作る。
            let mut turns: Vec<_> = (0..next(60))
                .map(|_| {
                    let start = next(200) * 100_000;
                    let length = if next(8) == 0 { 150 } else { next(12) };
                    let speaker = ["d", "b", "c", "a"].get(next(5) as usize).copied();
                    let track = ["x", "y"][next(2) as usize];
                    turn(track, speaker, start, start + length * 100_000)
                })
                .collect();
            turns.sort_by_key(|turn| (turn.start, turn.end));
            let spans = spoken_spans(&turns);
            for _ in 0..60 {
                let (track, start) = (["x", "y", "z"][next(3) as usize], next(210) * 100_000);
                let end = start + next(40) * 100_000;
                let full = mon_core::speaker_share::speaking_us(
                    turns
                        .iter()
                        .filter(|turn| turn.track == track)
                        .filter_map(|turn| Some((turn.speaker.clone()?, turn.start, turn.end))),
                    start,
                    end,
                );
                let full = mon_core::speaker_share::assign_by_speaking(full.into_iter().collect());
                assert_eq!(overlapping(&[], &spans, track, start, end), full);
                none += usize::from(full.is_empty());
                several += usize::from(full.len() > 1);
            }
        }
        assert!(none > 100 && several > 100, "{none} {several}");
    }

    #[test]
    fn utterances_touching_an_unrecovered_gap_get_no_speaker() {
        let turns = spoken_spans(&[turn("a", Some("s"), 0, 10_000_000)]);
        let gaps = [("a".to_string(), 2_000_000, 3_000_000)];
        let assigned = |start, end| overlapping(&gaps, &turns, "a", start, end);
        assert_eq!(assigned(0, 2_000_000), ["s"]);
        assert!(assigned(0, 2_000_001).is_empty());
        assert!(assigned(2_999_999, 5_000_000).is_empty());
        assert_eq!(assigned(3_000_000, 5_000_000), ["s"]);
        let other = [("b".to_string(), 0, 10_000_000)];
        assert_eq!(overlapping(&other, &turns, "a", 0, 2_000_000), ["s"]);
    }

    // 話者分離の結果や保存済みの話者を反映した版を作る SQL は、発言の数だけ準備し直さない。
    #[test]
    fn publishing_speakers_prepares_each_statement_once() {
        type Publish = fn(&Transaction<'_>, &str, &str) -> Result<String, String>;
        // 話者分離の結果は話者を持ち、再生成した文字起こしは持たない。
        for (publish, speakers) in [
            (merge_separated_speakers as Publish, true),
            (reassign_saved_speakers, false),
        ] {
            let prepared = |count| {
                let temp = tempfile::tempdir().unwrap();
                let storage = Storage::open(temp.path().to_owned()).unwrap();
                let meeting = saved_meeting(&storage);
                let base = storage
                    .create_analysis_candidate(&meeting.id, input_with_utterances(count))
                    .unwrap();
                storage
                    .commit_analysis_candidate(&meeting.id, &base, 0, false)
                    .unwrap();
                let mut input = input_with_utterances(count);
                if !speakers {
                    input.speakers.clear();
                    input.segments.clear();
                    for utterance in &mut input.utterances {
                        utterance.speaker_keys.clear();
                    }
                }
                let candidate = storage
                    .create_analysis_candidate(&meeting.id, input)
                    .unwrap();
                // 工程の記録を作らずに公開できるよう結果の版も確定し、現在版は元に戻す。
                storage
                    .commit_analysis_candidate(&meeting.id, &candidate, 1, false)
                    .unwrap();
                with_test_database(&storage, |db| {
                    db.execute(
                        "UPDATE meetings SET current_analysis_id=?1 WHERE id=?2",
                        params![base, meeting.id],
                    )
                    .unwrap();
                });
                prepared_statements(&storage, || {
                    with_test_database(&storage, |db| {
                        let tx = db.transaction().unwrap();
                        publish(&tx, &meeting.id, &candidate).unwrap();
                    })
                })
                .1
            };
            assert_eq!(prepared(40), prepared(2));
        }
    }
}
