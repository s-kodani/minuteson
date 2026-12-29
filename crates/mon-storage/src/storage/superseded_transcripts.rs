//! 最新ではなくなった文字起こしの中身（本文・話者・話者の区間・声の照合結果）を消す。
//!
//! 文字起こしは保存し直すたびに一式を新しく書くので、消さないと古い一式がたまり続ける。
//! 議事録や処理の記録が参照するため、解析版の行（IDと内容ハッシュ）は残し、
//! `analysis_content_removals` に消したことを記録する。
use super::*;
use rusqlite::{config::DbConfig, OptionalExtension, Transaction, TransactionBehavior};
use std::collections::BTreeSet;

/// 解析版の中身を消したか。消した版は、内容ハッシュを計算し直せない。
pub(super) fn removed(db: &Connection, analysis: &str) -> Result<bool, String> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM analysis_content_removals WHERE analysis_id=?1)",
        [analysis],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

/// 解析版 `output` を作った話者分離の開始時に、人が話者を決めていた発言の由来。
pub(super) fn fixed_manual_lineages(
    db: &Connection,
    output: &str,
) -> Result<BTreeSet<String>, String> {
    db.prepare(
        "WITH inputs(id) AS (SELECT input_analysis_id FROM processing_jobs WHERE output_analysis_id=?1 AND kind='diarization')
         SELECT u.lineage_id FROM inputs i JOIN diarization_manual_assignments d ON d.analysis_id=i.id
           JOIN utterances u ON u.id=d.utterance_id AND u.analysis_revision_id=d.analysis_id
         UNION SELECT l.value FROM inputs i JOIN analysis_content_removals r ON r.analysis_id=i.id, json_each(r.manual_lineages_json) l",
    )
    .map_err(|e| e.to_string())?
    .query_map([output], |r| r.get(0))
    .map_err(|e| e.to_string())?
    .collect::<Result<_, _>>()
    .map_err(|e| e.to_string())
}

impl Storage {
    /// 最新ではない文字起こしの中身を消し、消した版の数を返す。
    ///
    /// 会議の処理・削除が終わっていなければ、その会議には触れない。1つの版ごとに確定するので、
    /// 途中で止めても、次に呼んだときに続きから進む。
    pub fn remove_superseded_transcripts(
        &self,
        stopping: &impl Fn() -> bool,
    ) -> Result<usize, String> {
        let meetings: Vec<String> = {
            let db = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            let mut query = db
                .prepare(
                    "SELECT m.id FROM meetings m WHERE m.current_analysis_id IS NOT NULL AND EXISTS(
                       SELECT 1 FROM analysis_revisions a WHERE a.meeting_id=m.id AND a.id!=m.current_analysis_id
                         AND NOT EXISTS(SELECT 1 FROM analysis_content_removals r WHERE r.analysis_id=a.id))
                     ORDER BY m.id",
                )
                .map_err(|e| e.to_string())?;
            let rows = query
                .query_map([], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
        };
        let mut count = 0;
        for meeting in meetings {
            loop {
                if stopping() {
                    return Ok(count);
                }
                self.require_data_writable()?;
                let mut db = self
                    .connection
                    .lock()
                    .map_err(|_| "DBロックを取得できません")?;
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|e| e.to_string())?;
                let Some((analysis, separated)) = next(&tx, &meeting)? else {
                    break;
                };
                remove(&tx, &analysis, separated)?;
                tx.commit().map_err(|e| e.to_string())?;
                count += 1;
            }
        }
        Ok(count)
    }
}

/// 中身を消してよい解析版を1つ選ぶ。話者分離を反映した版かどうかも返す。
fn next(tx: &Transaction<'_>, meeting: &str) -> Result<Option<(String, bool)>, String> {
    if meeting_access::reserved(tx, meeting)? {
        return Ok(None);
    }
    let busy: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM processing_jobs WHERE meeting_id=?1 AND state NOT IN ('succeeded','failed','cancelled'))
               OR EXISTS(SELECT 1 FROM analysis_flows WHERE meeting_id=?1 AND stage IN ('pending','transcription','diarization'))
               OR EXISTS(SELECT 1 FROM post_analysis_intents WHERE meeting_id=?1 AND phase IN ('completion_pending','completion_enqueued','matching_pending','matching_enqueued'))
               OR EXISTS(SELECT 1 FROM analysis_revisions WHERE meeting_id=?1 AND publication_state='building')
               OR EXISTS(SELECT 1 FROM maintenance_operations WHERE meeting_id=?1 AND state!='completed')",
            [meeting],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if busy {
        return Ok(None);
    }
    // 再試行できる処理（止まった工程と、種類ごとの最後の処理が失敗・取消のもの）の
    // 入力と結果は残す。後の処理が成功すれば、次に呼んだときに消える。
    tx.query_row(
        "WITH kept(input,output) AS (
           SELECT j.input_analysis_id,j.output_analysis_id FROM processing_jobs j WHERE j.meeting_id=?1 AND (
             (j.state IN ('failed','cancelled') AND NOT EXISTS(
               SELECT 1 FROM processing_jobs n WHERE n.meeting_id=j.meeting_id AND n.kind=j.kind AND n.rowid>j.rowid))
             OR EXISTS(SELECT 1 FROM analysis_flows f WHERE f.meeting_id=j.meeting_id AND f.stage!='review'
               AND j.id IN (f.transcription_job_id,f.diarization_job_id))))
         SELECT a.id,a.publication_state='committed' AND (
             EXISTS(SELECT 1 FROM speaker_segments s WHERE s.analysis_revision_id=a.id)
             OR EXISTS(SELECT 1 FROM utterances u JOIN utterance_speakers s ON s.utterance_id=u.id
               WHERE u.analysis_revision_id=a.id AND s.assignment_source='inferred'))
         FROM analysis_revisions a JOIN meetings m ON m.id=a.meeting_id
         WHERE a.meeting_id=?1 AND a.id!=m.current_analysis_id
           AND NOT EXISTS(SELECT 1 FROM analysis_content_removals r WHERE r.analysis_id=a.id)
           AND NOT EXISTS(SELECT 1 FROM kept WHERE a.id IN (input,output))
           AND NOT EXISTS(SELECT 1 FROM working_drafts d WHERE d.base_analysis_id=a.id)
         ORDER BY a.revision_no LIMIT 1",
        [meeting],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// 確定した版の変更を禁じるトリガーを、この処理の間だけ外す。
struct TriggerGuard<'a>(&'a Transaction<'a>);
impl Drop for TriggerGuard<'_> {
    fn drop(&mut self) {
        let _ = self
            .0
            .set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, true);
    }
}

fn remove(tx: &Transaction<'_>, analysis: &str, separated: bool) -> Result<(), String> {
    let err = |e: rusqlite::Error| e.to_string();
    // 空いた場所に本文を残さない。
    tx.execute_batch("PRAGMA secure_delete=ON").map_err(err)?;
    tx.execute(
        "INSERT INTO analysis_content_removals(analysis_id,speakers_separated,manual_lineages_json,removed_at)
         SELECT ?1,?2,(SELECT json_group_array(u.lineage_id) FROM diarization_manual_assignments d
           JOIN utterances u ON u.id=d.utterance_id AND u.analysis_revision_id=d.analysis_id WHERE d.analysis_id=?1),?3",
        params![analysis, separated, now_ms()?],
    )
    .map_err(err)?;
    tx.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .map_err(err)?;
    let _triggers = TriggerGuard(tx);
    for sql in [
        "DELETE FROM diarization_manual_assignments WHERE analysis_id=?1",
        "DELETE FROM utterance_speakers WHERE utterance_id IN (SELECT id FROM utterances WHERE analysis_revision_id=?1)",
        "DELETE FROM utterances WHERE analysis_revision_id=?1",
        "DELETE FROM speaker_segments WHERE analysis_revision_id=?1",
        "DELETE FROM voice_matches WHERE analysis_revision_id=?1",
        "DELETE FROM speakers WHERE analysis_revision_id=?1",
    ] {
        tx.execute(sql, [analysis]).map_err(err)?;
    }
    Ok(())
}
