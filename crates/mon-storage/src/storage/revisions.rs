use super::*;
#[cfg(any(test, feature = "test-support"))]
use rusqlite::TransactionBehavior;
use rusqlite::{types::ValueRef, Params, Transaction};

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommittedAnalysis {
    pub id: String,
    pub content_hash: String,
    pub meeting_lock_version: i64,
}

impl Storage {
    #[cfg(any(test, feature = "test-support"))]
    pub fn commit_analysis_candidate(
        &self,
        meeting_id: &str,
        revision_id: &str,
        expected_meeting_lock_version: i64,
        _confirm_replacing_previous: bool,
    ) -> Result<CommittedAnalysis, String> {
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let content_hash = analysis_content_hash(&tx, revision_id)?;
        if tx
            .execute(
                "UPDATE analysis_revisions SET content_hash=?1, publication_state='committed'
             WHERE id=?2 AND meeting_id=?3 AND publication_state='candidate'",
                params![content_hash, revision_id, meeting_id],
            )
            .map_err(|e| e.to_string())?
            != 1
        {
            return Err("解析候補が見つかりません".into());
        }
        tx.execute(
            "DELETE FROM working_drafts WHERE meeting_id=?1",
            [meeting_id],
        )
        .map_err(|e| e.to_string())?;
        if tx.execute(
            "UPDATE meetings SET current_analysis_id=?1,lock_version=lock_version+1,updated_at=?2
             WHERE id=?3 AND lock_version=?4",
            params![revision_id, now_ms()?, meeting_id, expected_meeting_lock_version],
        ).map_err(|e| e.to_string())? != 1 {
            return Err("会議が変更されています".into());
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(CommittedAnalysis {
            id: revision_id.to_owned(),
            content_hash,
            meeting_lock_version: expected_meeting_lock_version + 1,
        })
    }

    #[allow(dead_code)]
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn verify_analysis_content_hash(&self, revision_id: &str) -> Result<bool, String> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません".to_string())?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|error| error.to_string())?;
        let expected: Option<String> = transaction
            .query_row(
                "SELECT content_hash FROM analysis_revisions WHERE id = ?1 AND publication_state IN ('committed', 'internal_snapshot')",
                params![revision_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        let expected = expected.ok_or("確定済み解析版が見つかりません")?;
        let actual = analysis_content_hash(&transaction, revision_id)?;
        Ok(expected == actual)
    }
}

/// このトランザクションで、中身と保存済みハッシュの一致を確かめた版。作ったばかりの版を含む。
/// 版を写して使う処理はこの値を受け取り、同じトランザクションで照合し直さない。
pub(super) struct VerifiedRevision {
    id: String,
    hash: String,
}

impl VerifiedRevision {
    pub(super) fn id(&self) -> &str {
        &self.id
    }
    pub(super) fn hash(&self) -> &str {
        &self.hash
    }
}

/// 版の中身全体を読み、保存済みハッシュと照合する。版を写す・固定する・確定する前に使う。
/// 版の行は確定後にトリガーで変えられないため、表示と版の比較は保存済みハッシュで足りる。
pub(super) fn verify_revision(
    transaction: &Transaction<'_>,
    id: &str,
    hash: &str,
    changed: &str,
) -> Result<VerifiedRevision, String> {
    if analysis_content_hash(transaction, id)? != hash {
        return Err(changed.into());
    }
    Ok(VerifiedRevision {
        id: id.to_owned(),
        hash: hash.to_owned(),
    })
}

/// 組み立てた版の中身からハッシュを作り、公開状態を確定する。
pub(super) fn seal_revision(
    transaction: &Transaction<'_>,
    id: &str,
    state: &str,
) -> Result<VerifiedRevision, String> {
    let hash = analysis_content_hash(transaction, id)?;
    transaction
        .execute(
            "UPDATE analysis_revisions SET content_hash = ?1, publication_state = ?3 WHERE id = ?2 AND publication_state = 'building'",
            params![hash, id, state],
        )
        .map_err(|error| error.to_string())?;
    Ok(VerifiedRevision {
        id: id.to_owned(),
        hash,
    })
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static CONTENT_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// このスレッドで解析版の内容全体のハッシュを計算した回数。
#[cfg(any(test, feature = "test-support"))]
pub(super) fn content_hashes() -> usize {
    CONTENT_HASHES.get()
}

/// 版の割り当て。`utterance_speakers` の索引は主キーだけなので、版の発言から引く。
const ASSIGNMENTS_SQL: &str = "SELECT a.utterance_id, a.speaker_id, a.role, a.assignment_source FROM utterances u CROSS JOIN utterance_speakers a ON a.utterance_id=u.id AND a.analysis_revision_id=u.analysis_revision_id WHERE u.analysis_revision_id = ?1 ORDER BY u.id, a.speaker_id";

pub(super) fn analysis_content_hash(
    transaction: &Transaction<'_>,
    revision_id: &str,
) -> Result<String, String> {
    #[cfg(any(test, feature = "test-support"))]
    CONTENT_HASHES.set(CONTENT_HASHES.get() + 1);
    let mut hasher = Sha256::new();
    hasher.update(b"mon-analysis-content-v1");
    for (marker, sql) in [
        ("revision", "SELECT meeting_id, parent_revision_id, revision_no, parent_content_hash, origin, audio_manifest_hash, profile_snapshot_json, config_json, schema_version FROM analysis_revisions WHERE id = ?1"),
        ("speakers", "SELECT id, lineage_id, label, display_name, input_scope, identification_state FROM speakers WHERE analysis_revision_id = ?1 ORDER BY id"),
        ("segments", "SELECT id, track_id, speaker_id, start_us, end_us, overlap_group_id, confidence FROM speaker_segments WHERE analysis_revision_id = ?1 ORDER BY id"),
        ("utterances", "SELECT id, track_id, lineage_id, sequence, start_us, end_us, recognized_text, effective_text, attribution_state, confidence FROM utterances WHERE analysis_revision_id = ?1 ORDER BY sequence, id"),
        ("assignments", ASSIGNMENTS_SQL),
    ] {
        hash_rows(transaction, &mut hasher, marker, sql, params![revision_id])?;
    }
    Ok(mon_core::hash::sha256_output_hex(hasher.finalize()))
}

fn hash_rows<P: Params>(
    transaction: &Transaction<'_>,
    hasher: &mut Sha256,
    marker: &str,
    sql: &str,
    parameters: P,
) -> Result<(), String> {
    hasher.update(marker.as_bytes());
    hasher.update([0xff]);
    let mut statement = transaction
        .prepare(sql)
        .map_err(|error| error.to_string())?;
    let columns = statement.column_count();
    let mut rows = statement
        .query(parameters)
        .map_err(|error| error.to_string())?;
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        hasher.update([0xfe]);
        for index in 0..columns {
            match row.get_ref(index).map_err(|error| error.to_string())? {
                ValueRef::Null => hasher.update([0]),
                ValueRef::Integer(value) => {
                    hasher.update([1]);
                    hasher.update(value.to_be_bytes());
                }
                ValueRef::Real(value) => {
                    hasher.update([2]);
                    hasher.update(value.to_bits().to_be_bytes());
                }
                ValueRef::Text(bytes) => {
                    hasher.update([3]);
                    hasher.update((bytes.len() as u64).to_be_bytes());
                    hasher.update(bytes);
                }
                ValueRef::Blob(bytes) => {
                    hasher.update([4]);
                    hasher.update((bytes.len() as u64).to_be_bytes());
                    hasher.update(bytes);
                }
            }
        }
    }
    hasher.update([0xfd]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 発言の ID の順と通し番号の順が違い、割り当てを順不同に入れた版と、別の版を1つ持つ保存先。
    fn fixed_revisions() -> (tempfile::TempDir, Storage) {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().to_owned()).unwrap();
        with_test_database(&storage, |db| {
            db.execute_batch(
                "PRAGMA foreign_keys=OFF;
                 INSERT INTO analysis_revisions(id,meeting_id,revision_no,origin,publication_state,audio_manifest_hash,profile_snapshot_json,config_json,content_hash,schema_version,created_at)
                   VALUES('v','m',1,'engine','building',printf('%064d',1),'{}','{}',printf('%064d',2),1,0),
                         ('w','m',2,'engine','building',printf('%064d',1),'{}','{}',printf('%064d',3),1,0);
                 INSERT INTO speakers(id,analysis_revision_id,lineage_id,label,input_scope,identification_state,created_at)
                   VALUES('s2','v','l2','話者2','all','unknown',0),('s1','v','l1','話者1','all','unknown',0),('t1','w','l1','話者1','all','unknown',0);
                 INSERT INTO utterances(id,meeting_id,analysis_revision_id,track_id,lineage_id,sequence,start_us,end_us,recognized_text,effective_text,attribution_state)
                   VALUES('u3','m','v','k','n3',0,0,1,'一','一','assigned'),
                         ('u1','m','v','k','n1',1,1,2,'二','二','overlap'),
                         ('u2','m','v','k','n2',2,2,3,'三','三','overlap'),
                         ('x1','m','w','k','n1',0,0,1,'別','別','assigned');
                 INSERT INTO utterance_speakers(utterance_id,speaker_id,analysis_revision_id,role,assignment_source)
                   VALUES('u2','s2','v','overlap','inferred'),('u1','s2','v','primary','manual'),
                         ('x1','t1','w','primary','inferred'),('u2','s1','v','primary','inferred'),
                         ('u3','s1','v','primary','inferred'),('u1','s1','v','overlap','inferred');",
            )
            .unwrap();
        });
        (temp, storage)
    }

    // 保存済みのハッシュは版を作り直さずに照合する。問い合わせを書き換えても値を変えない。
    #[test]
    fn content_hash_of_a_saved_revision_does_not_change() {
        let (_temp, storage) = fixed_revisions();
        let hash = with_test_database(&storage, |db| {
            analysis_content_hash(&db.transaction().unwrap(), "v").unwrap()
        });
        assert_eq!(
            hash,
            "6bdacb27ab4c2925a5b7c7971f818052d7888a1791a3d477f8264457924ca83a"
        );
    }

    #[test]
    fn revision_queries_return_only_the_rows_of_their_revision() {
        let (_temp, storage) = fixed_revisions();
        with_test_database(&storage, |db| {
            db.execute_batch(
                "INSERT INTO speakers(id,analysis_revision_id,lineage_id,label,input_scope,identification_state,created_at)
                   VALUES('s3','v','l3','話者3','all','unknown',0);
                 UPDATE analysis_revisions SET meeting_id='other' WHERE id='w';
                 UPDATE analysis_revisions SET publication_state='committed' WHERE id IN ('v','w');",
            )
            .unwrap();
            let unused: Vec<String> = db
                .prepare(crate::storage::analysis_flows::UNUSED_SPEAKERS_SQL)
                .unwrap()
                .query_map(["v"], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(unused, ["s3"]);
            let referenced = |speaker: &str| -> bool {
                db.query_row(
                    crate::storage::transcript_consolidation::SPEAKER_REFERENCED_SQL,
                    ["v", speaker],
                    |row| row.get(0),
                )
                .unwrap()
            };
            assert!(referenced("s1") && referenced("s2"));
            assert!(!referenced("s3") && !referenced("t1"));
            let separated = |meeting: &str| {
                crate::storage::analysis_flows::speakers_separated(db, meeting).unwrap()
            };
            assert!(separated("m") && separated("other"));
            db.execute_batch(
                "DROP TRIGGER assignments_frozen_update;
                 UPDATE utterance_speakers SET assignment_source='manual' WHERE analysis_revision_id='w';",
            )
            .unwrap();
            assert!(separated("m") && !separated("other"));
        });
    }

    // 版で絞る問い合わせは、全会議の割り当てを読まない。割り当ての別名は `a`。
    #[test]
    fn revision_queries_never_scan_every_assignment() {
        let (_temp, storage) = fixed_revisions();
        with_test_database(&storage, |db| {
            for sql in [
                ASSIGNMENTS_SQL,
                crate::storage::analysis_flows::SPEAKERS_SEPARATED_SQL,
                crate::storage::analysis_flows::UNUSED_SPEAKERS_SQL,
                crate::storage::transcript_consolidation::SPEAKER_REFERENCED_SQL,
            ] {
                let mut query = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
                let parameters = vec![""; query.parameter_count()];
                let plan: Vec<String> = query
                    .query_map(rusqlite::params_from_iter(parameters), |row| row.get(3))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert!(
                    plan.iter().any(|step| step.starts_with("SEARCH a USING"))
                        && plan.iter().all(|step| !step.starts_with("SCAN a ")
                            && step != "SCAN a"
                            && !step.contains("utterance_speakers ")),
                    "{sql}\n{plan:#?}"
                );
            }
        });
    }
}
