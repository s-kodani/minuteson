//! 保存済みの話者区間（`speaker_segments`）から、発言ごとに各話者が話した時間を求める。
//!
//! 話者分離をやり直していない会議でも、発言のメインの話者（いちばん長く話した話者）を
//! 決められる。保存するデータは変えず、読むときに計算する。
use super::analysis::AnalysisView;
use super::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// 発言の中で、ある話者が話した時間。画面の「+N人」の割合に使う。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeakerShare {
    pub speaker_id: String,
    pub duration_us: i64,
}

/// 発言ID → 発言の範囲に重なる話者と話した時間（話者IDの順）。
pub type SpeakerShares = HashMap<String, Vec<SpeakerShare>>;

/// 版の話者区間を、話者ごとに重なりをまとめて保持する。
pub(super) struct SpeakerSpans {
    /// 音声トラックID → 話者ID → 開始順で重ならない区間。
    tracks: HashMap<String, BTreeMap<String, Vec<(i64, i64)>>>,
}

impl SpeakerSpans {
    /// `speaker` は保存された話者IDを、数える話者IDへ読み替える（統合の下書き用）。
    pub(super) fn load(
        connection: &Connection,
        analysis_id: &str,
        speaker: &dyn Fn(&str) -> String,
    ) -> Result<Self, String> {
        // 再生用に正本のトラックへ読み替えた発言にも、保存時のトラックの発言にも合わせる。
        let mut query = connection
            .prepare("SELECT s.track_id,COALESCE((SELECT a.track_id FROM meeting_audio_commits a WHERE a.meeting_id=s.meeting_id),s.track_id),s.speaker_id,s.start_us,s.end_us FROM speaker_segments s WHERE s.analysis_revision_id=?1 AND s.speaker_id IS NOT NULL LIMIT 500001")
            .map_err(|e| e.to_string())?;
        let rows = query
            .query_map([analysis_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        if rows.len() > 500_000 {
            return Err("話者区間の件数が大きすぎます".into());
        }
        let mut segments = Vec::with_capacity(rows.len());
        for (track, canonical, saved_speaker, start, end) in rows {
            let speaker = speaker(&saved_speaker);
            if canonical != track {
                segments.push((canonical, speaker.clone(), start, end));
            }
            segments.push((track, speaker, start, end));
        }
        Ok(Self::new(segments))
    }

    /// 音声トラックID・話者ID・開始・終了の区間をまとめる。
    pub(super) fn new(segments: impl IntoIterator<Item = (String, String, i64, i64)>) -> Self {
        let mut tracks: HashMap<String, BTreeMap<String, Vec<(i64, i64)>>> = HashMap::new();
        for (track, speaker, start, end) in segments {
            if end <= start {
                continue;
            }
            tracks
                .entry(track)
                .or_default()
                .entry(speaker)
                .or_default()
                .push((start, end));
        }
        for speakers in tracks.values_mut() {
            for spans in speakers.values_mut() {
                spans.sort_unstable();
                let mut merged: Vec<(i64, i64)> = Vec::with_capacity(spans.len());
                for &(start, end) in spans.iter() {
                    match merged.last_mut() {
                        Some(last) if start <= last.1 => last.1 = last.1.max(end),
                        _ => merged.push((start, end)),
                    }
                }
                *spans = merged;
            }
        }
        Self { tracks }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// 発言の範囲で各話者が話した時間（正のものだけ、話者IDの順）。
    pub(super) fn durations(&self, track: &str, start_us: i64, end_us: i64) -> Vec<SpeakerShare> {
        let Some(speakers) = self.tracks.get(track) else {
            return Vec::new();
        };
        speakers
            .iter()
            .filter_map(|(speaker, spans)| {
                let duration: i64 = near(spans, start_us, end_us)
                    .iter()
                    .map(|span| span.1.min(end_us) - span.0.max(start_us))
                    .sum();
                (duration > 0).then(|| SpeakerShare {
                    speaker_id: speaker.clone(),
                    duration_us: duration,
                })
            })
            .collect()
    }
}

/// 開始順で重ならない区間のうち、範囲に正の長さで重なるもの。
fn near(spans: &[(i64, i64)], start_us: i64, end_us: i64) -> &[(i64, i64)] {
    let rest = &spans[spans.partition_point(|span| span.1 <= start_us)..];
    &rest[..rest.partition_point(|span| span.0 < end_us)]
}

/// 画面へ渡す、発言ごとの話者と話した時間。話者区間がない会議では空。
pub(super) fn presentation_shares(
    connection: &Connection,
    view: &AnalysisView,
) -> Result<SpeakerShares, String> {
    let spans = SpeakerSpans::load(connection, &view.id, &|id| id.to_owned())?;
    if spans.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(view
        .utterances
        .iter()
        .filter_map(|u| {
            let shares = spans.durations(&u.track_id, u.start_us, u.end_us);
            (!shares.is_empty()).then(|| (u.id.clone(), shares))
        })
        .collect())
}

/// 発言ごとのメインの話者（発言の話者のうち、いちばん長く話した話者）。
/// `view` の発言の話者（`speaker_ids`）の中から選ぶ。話者を付けていない発言は入れない。
/// 話者区間がなく話した時間を求められないときは、`speaker_ids` の先頭にする。
/// `speaker` は保存された話者IDを、`speaker_ids` の話者IDへ読み替える（統合の下書き用）。
pub(super) fn main_speakers(
    connection: &Connection,
    view: &AnalysisView,
    speaker: &dyn Fn(&str) -> String,
) -> Result<HashMap<String, String>, String> {
    let spans = SpeakerSpans::load(connection, &view.id, speaker)?;
    let mut result = HashMap::new();
    for utterance in &view.utterances {
        if utterance.speaker_ids.is_empty() {
            continue;
        }
        let durations: BTreeMap<String, i64> = spans
            .durations(&utterance.track_id, utterance.start_us, utterance.end_us)
            .into_iter()
            .map(|share| (share.speaker_id, share.duration_us))
            .collect();
        if let Some(index) = mon_core::speaker_share::main_index(&utterance.speaker_ids, &durations)
        {
            result.insert(utterance.id.clone(), utterance.speaker_ids[index].clone());
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(rows: &[(&str, &str, i64, i64)]) -> SpeakerSpans {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE meeting_audio_commits(meeting_id TEXT, track_id TEXT);
                 CREATE TABLE speaker_segments(track_id TEXT,meeting_id TEXT,analysis_revision_id TEXT,speaker_id TEXT,start_us INTEGER,end_us INTEGER);",
            )
            .unwrap();
        for (track, speaker, start, end) in rows {
            connection
                .execute(
                    "INSERT INTO speaker_segments VALUES(?1,'m','a',?2,?3,?4)",
                    params![track, speaker, start, end],
                )
                .unwrap();
        }
        SpeakerSpans::load(&connection, "a", &|id| id.to_owned()).unwrap()
    }

    #[test]
    fn durations_union_same_speaker_spans_and_clip_to_the_utterance() {
        let spans = spans(&[
            ("t", "a", 0, 400),
            ("t", "a", 300, 700),
            ("t", "b", 650, 2_000),
            ("other", "c", 0, 5_000),
        ]);
        let shares = spans.durations("t", 100, 1_000);
        assert_eq!(
            shares,
            vec![
                SpeakerShare {
                    speaker_id: "a".into(),
                    duration_us: 600
                },
                SpeakerShare {
                    speaker_id: "b".into(),
                    duration_us: 350
                },
            ]
        );
        assert!(spans.durations("t", 5_000, 6_000).is_empty());
        assert!(spans.durations("missing", 0, 1_000).is_empty());
    }

    /// 発言ごとに調べる区間は、会議の長さによらず、発言と重なるものだけになる。
    #[test]
    fn only_spans_overlapping_the_utterance_are_examined() {
        let spans: Vec<_> = (0..1_000).map(|n| (n * 10, n * 10 + 5)).collect();
        assert_eq!(near(&spans, 5_000, 5_020), [(5_000, 5_005), (5_010, 5_015)]);
        assert_eq!(near(&spans, 5_004, 5_011), [(5_000, 5_005), (5_010, 5_015)]);
        assert!(near(&spans, 5_005, 5_010).is_empty());
        assert!(near(&spans, 20_000, 20_010).is_empty());
        assert!(near(&[], 0, 10).is_empty());
    }

    #[test]
    fn merged_speakers_count_their_union_once() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE meeting_audio_commits(meeting_id TEXT, track_id TEXT);
                 CREATE TABLE speaker_segments(track_id TEXT,meeting_id TEXT,analysis_revision_id TEXT,speaker_id TEXT,start_us INTEGER,end_us INTEGER);
                 INSERT INTO speaker_segments VALUES('t','m','a','old',0,500);
                 INSERT INTO speaker_segments VALUES('t','m','a','new',300,900);",
            )
            .unwrap();
        let spans = SpeakerSpans::load(&connection, "a", &|id| {
            if id == "old" { "new" } else { id }.to_owned()
        })
        .unwrap();
        assert_eq!(
            spans.durations("t", 0, 1_000),
            vec![SpeakerShare {
                speaker_id: "new".into(),
                duration_us: 900
            }]
        );
    }

    /// 保存した順では話者Bが先頭（これまでの primary）でも、発言の中でいちばん長く
    /// 話した話者Aがメインになる。保存データは書き換えない。
    #[test]
    fn saved_meetings_pick_the_main_speaker_from_the_stored_segments() {
        use super::super::analysis::tests::{input, saved_meeting};
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        let meeting = saved_meeting(&storage);
        let mut analysis = input();
        analysis.utterances[0].speaker_keys = vec!["b".into(), "a".into()];
        let id = storage
            .create_analysis_candidate(&meeting.id, analysis)
            .unwrap();
        storage
            .commit_analysis_candidate(&meeting.id, &id, meeting.lock_version, false)
            .unwrap();
        let presentation = storage
            .load_current_analysis_presentation(&meeting.id)
            .unwrap()
            .unwrap();
        let by_label = |label: &str| {
            presentation
                .analysis
                .speakers
                .iter()
                .find(|s| s.label == label)
                .unwrap()
                .id
                .clone()
        };
        let (a, b) = (by_label("話者A"), by_label("話者B"));
        let utterance = &presentation.analysis.utterances[0];
        // 保存した順は変えない（先頭は B のまま）。
        assert_eq!(utterance.speaker_ids, vec![b.clone(), a.clone()]);
        // 発言（100_000〜800_000）の中で、A は 600_000、B は 300_000 話している（話者IDの順）。
        let mut expected = vec![
            SpeakerShare {
                speaker_id: a.clone(),
                duration_us: 600_000,
            },
            SpeakerShare {
                speaker_id: b.clone(),
                duration_us: 300_000,
            },
        ];
        expected.sort_by(|x, y| x.speaker_id.cmp(&y.speaker_id));
        assert_eq!(presentation.speaker_shares[&utterance.id], expected);
        // 議事録の入力は、メインの話者だけを渡す。
        let minutes = storage
            .preview_minutes_optimization_input(&meeting.id)
            .unwrap();
        assert_eq!(minutes.main_speakers[&utterance.id], a);
        assert_eq!(
            minutes.main_speaker_id(&minutes.analysis.utterances[0]),
            Some(a.as_str())
        );
    }
}
