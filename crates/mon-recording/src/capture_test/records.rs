//! 録音テストの所有台帳のうち、両 OS で同じ部分。表とトリガー、記録の形式と照合、状態の移り変わりを
//! 持つ。台帳と音声の占有・非公開の確認は OS ごとの `journal` が行う。
use super::Request;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

pub(super) const RECORD_LIMIT: usize = 16 * 1024;
pub(super) const DATABASE_LIMIT: u64 = 16 * 1024 * 1024;
/// 台帳に持つ行の上限。台帳のファイルが `DATABASE_LIMIT` を超えると開けなくなるので、行を増やし続けない。
const RUN_LIMIT: i64 = 4096;
/// 上限に達したときに残す、新しい行の数。上限より小さくして、片付けを毎回は行わない。
const RUNS_KEPT: i64 = 2048;
pub(super) type Schema = Vec<(String, String, String)>;

/// OS ごとに違う文言。トリガーの中止文言は台帳に保存され、開くときに照合するので変えない。
pub(super) struct Wording {
    aborts: [&'static str; 4],
    too_large: &'static str,
    mismatch: &'static str,
    several_pending: &'static str,
    wrong_identity: &'static str,
    missing: &'static str,
    changed: &'static str,
}
#[cfg(any(test, not(windows)))]
pub(super) const MACOS: Wording = Wording {
    aborts: [
        "capture test root is immutable",
        "capture test root is retained",
        "capture test ownership is immutable",
        "capture test ownership is retained",
    ],
    too_large: "テスト所有記録が大きすぎます",
    mismatch: "テスト所有記録の内容が一致しません",
    several_pending: "複数の未完テスト記録があります。自動回収していません",
    wrong_identity: "テスト所有記録のID・版が不正です",
    missing: "テスト所有記録がありません",
    changed: "テスト所有記録が変更されています",
};
#[cfg(any(test, windows))]
pub(super) const WINDOWS: Wording = Wording {
    aborts: [
        "immutable root",
        "retained root",
        "immutable ownership",
        "retained ownership",
    ],
    too_large: "テスト所有記録が上限を超えています",
    mismatch: "テスト所有記録のSHA・容量が不正です",
    several_pending: "複数の未完テストを保持しています",
    wrong_identity: "テスト所有のID・版が不正です",
    missing: "テスト所有がありません",
    changed: "テスト所有が変更されています",
};
#[cfg(not(windows))]
const WORDING: Wording = MACOS;
#[cfg(windows)]
const WORDING: Wording = WINDOWS;

pub(super) fn schema_sql(wording: &Wording) -> String {
    let [root_fixed, root_retained, run_fixed, run_retained] = wording.aborts;
    format!(
        "
CREATE TABLE metadata(id INTEGER PRIMARY KEY CHECK(id=1),proof TEXT NOT NULL,hash TEXT NOT NULL);
CREATE TABLE runs(id TEXT PRIMARY KEY,proof TEXT NOT NULL,hash TEXT NOT NULL,state TEXT NOT NULL CHECK(state IN ('allocated','removed')));
CREATE TRIGGER metadata_fixed BEFORE UPDATE ON metadata BEGIN SELECT RAISE(ABORT,'{root_fixed}'); END;
CREATE TRIGGER metadata_retained BEFORE DELETE ON metadata BEGIN SELECT RAISE(ABORT,'{root_retained}'); END;
CREATE TRIGGER runs_fixed BEFORE UPDATE ON runs WHEN NEW.id!=OLD.id OR NEW.proof!=OLD.proof OR NEW.hash!=OLD.hash OR (OLD.state='removed' AND NEW.state!='removed') BEGIN SELECT RAISE(ABORT,'{run_fixed}'); END;
CREATE TRIGGER runs_retained BEFORE DELETE ON runs BEGIN SELECT RAISE(ABORT,'{run_retained}'); END;
"
    )
}
/// この OS の台帳を新しく作る SQL。
pub(super) fn create_sql() -> String {
    schema_sql(&WORDING)
}
pub(super) fn schema(db: &Connection) -> Result<Schema, String> {
    db.prepare("SELECT type,name,sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' AND sql IS NOT NULL ORDER BY type,name")
        .map_err(|e|e.to_string())?.query_map([],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
        .map_err(|e|e.to_string())?.collect::<Result<_,_>>().map_err(|e|e.to_string())
}
/// 開いた台帳の形式と比べる値。
pub(super) fn expected_schema() -> Result<Schema, String> {
    let db = Connection::open_in_memory().map_err(|e| e.to_string())?;
    db.execute_batch(&create_sql()).map_err(|e| e.to_string())?;
    schema(&db)
}
pub(super) fn hash(value: &str) -> String {
    mon_core::hash::sha256_hex(value.as_bytes())
}
pub(super) fn encode<T: Serialize>(value: &T) -> Result<(String, String), String> {
    let proof = serde_json::to_string(value).map_err(|e| e.to_string())?;
    if proof.len() > RECORD_LIMIT {
        return Err(WORDING.too_large.into());
    }
    let digest = hash(&proof);
    Ok((proof, digest))
}
pub(super) fn decode<T: DeserializeOwned>(proof: &str, digest: &str) -> Result<T, String> {
    if proof.len() > RECORD_LIMIT || hash(proof) != digest {
        return Err(WORDING.mismatch.into());
    }
    serde_json::from_str(proof).map_err(|e| e.to_string())
}

/// 台帳を作るときに、保存先の証明を1行だけ残す。
pub(super) fn insert_metadata(db: &Connection, proof: &(String, String)) -> Result<(), String> {
    db.execute(
        "INSERT INTO metadata VALUES(1,?1,?2)",
        params![proof.0, proof.1],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}
pub(super) fn metadata(db: &Connection) -> Result<(String, String), String> {
    db.query_row("SELECT proof,hash FROM metadata WHERE id=1", [], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .map_err(|e| e.to_string())
}

/// 1回のテストの所有。`I` は OS ごとのファイルの識別子。
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pending<I> {
    pub(super) schema_version: u8,
    #[serde(with = "saved_request")]
    pub(super) request: Request,
    pub(super) directory: I,
    pub(super) lease: I,
    /// 読み込んだ行・追加した行のハッシュ。記録の本文には含めない。
    #[serde(skip)]
    pub(super) proof_hash: String,
}
/// 台帳に保存する開始条件の形式。録音は常に PC 全体なので取得範囲（`captureScope`）は使わないが、
/// 保存形式を変えないために PC 全体の値を書き続ける。以前の版が残した未回収の記録は、値が何でも読む。
mod saved_request {
    use super::super::ImportExpectation;
    use super::Request;
    use serde::{de::IgnoredAny, Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize)]
    struct SystemScope {
        mode: &'static str,
        application: Option<()>,
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Written<'a> {
        run_id: &'a str,
        microphone_uid: &'a str,
        capture_scope: SystemScope,
        expected_import: &'a ImportExpectation,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "camelCase")]
    struct Read {
        run_id: String,
        microphone_uid: String,
        #[serde(rename = "captureScope")]
        _capture_scope: IgnoredAny,
        expected_import: ImportExpectation,
    }

    pub(super) fn serialize<S: Serializer>(
        request: &Request,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        Written {
            run_id: &request.run_id,
            microphone_uid: &request.microphone_uid,
            capture_scope: SystemScope {
                mode: "system",
                application: None,
            },
            expected_import: &request.expected_import,
        }
        .serialize(serializer)
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Request, D::Error> {
        let saved = Read::deserialize(deserializer)?;
        Ok(Request {
            run_id: saved.run_id,
            microphone_uid: saved.microphone_uid,
            expected_import: saved.expected_import,
        })
    }
}
pub(super) fn payload_name(id: &str) -> String {
    format!("audio-{id}")
}
pub(super) fn lease_name(id: &str) -> String {
    format!("lease-{id}")
}
pub(super) fn validate_request(request: &Request) -> Result<(), String> {
    request.validate()?;
    if request.expected_import.revision > 9_007_199_254_740_991
        || request
            .expected_import
            .token
            .as_ref()
            .is_some_and(|id| !mon_media::input_levels::valid_owner(id))
    {
        return Err("テスト所有記録の取り込み条件が不正です".into());
    }
    Ok(())
}
/// 新しい所有を作る前の確認。未完のテストがなく、ID が未使用であること。行が上限に達していれば、
/// 片付けの済んだ古い行を消してから受け付ける。
pub(super) fn admit(db: &Connection, run_id: &str) -> Result<(), String> {
    let (blocked, count): (bool, i64) = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE id=?1 OR state='allocated'),(SELECT count(*) FROM runs)",
            [run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    if blocked {
        return Err("以前のテストの所有が残っているか、開始IDは受付済みです".into());
    }
    if count >= RUN_LIMIT {
        retire_removed(db)?;
    }
    Ok(())
}
/// 片付けの済んだ古い行だけを消す。行の削除を止めるトリガーは、同じトランザクションの中で外して
/// 同じ定義で作り直すので、台帳の形式は変わらず、以前の版でも開ける。途中で失敗すれば元に戻る。
/// 消した ID の再使用は、消さずに残る占有ファイル（`lease-<ID>`）の新規作成が失敗して拒まれる。
fn retire_removed(db: &Connection) -> Result<(), String> {
    let expected = expected_schema()?;
    let (_, _, trigger) = expected
        .iter()
        .find(|(_, name, _)| name == "runs_retained")
        .ok_or(WORDING.missing)?;
    let change = db.unchecked_transaction().map_err(|e| e.to_string())?;
    change
        .execute_batch(&format!(
            "DROP TRIGGER runs_retained;
             DELETE FROM runs WHERE state='removed' AND rowid NOT IN (SELECT rowid FROM runs ORDER BY rowid DESC LIMIT {RUNS_KEPT});
             {trigger};"
        ))
        .map_err(|e| e.to_string())?;
    if schema(&change)? != expected {
        return Err(WORDING.changed.into());
    }
    change.commit().map_err(|e| e.to_string())
}
/// 所有を `allocated` で記録する。
pub(super) fn insert<I: Serialize>(db: &Connection, record: &mut Pending<I>) -> Result<(), String> {
    let (proof, digest) = encode(record)?;
    db.execute(
        "INSERT INTO runs VALUES(?1,?2,?3,'allocated')",
        params![record.request.run_id, proof, digest],
    )
    .map_err(|e| e.to_string())?;
    record.proof_hash = digest;
    Ok(())
}
/// 回収していない所有。同時に残るのは1件まで。
pub(super) fn pending<I: DeserializeOwned>(db: &Connection) -> Result<Vec<Pending<I>>, String> {
    let rows = db
        .prepare("SELECT id,proof,hash FROM runs WHERE state='allocated' ORDER BY id LIMIT 2")
        .map_err(|e| e.to_string())?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if rows.len() > 1 {
        return Err(WORDING.several_pending.into());
    }
    rows.into_iter()
        .map(|(id, proof, digest)| {
            let mut record: Pending<I> = decode(&proof, &digest)?;
            validate_request(&record.request)?;
            if record.schema_version != 1 || record.request.run_id != id {
                return Err(WORDING.wrong_identity.into());
            }
            record.proof_hash = digest;
            Ok(record)
        })
        .collect()
}
/// 手元の所有が、台帳に `allocated` で残る行と同じであること。
pub(super) fn require_allocated<I: Serialize + DeserializeOwned>(
    db: &Connection,
    record: &Pending<I>,
) -> Result<(), String> {
    let row: Option<(String, String, String)> = db
        .query_row(
            "SELECT proof,hash,state FROM runs WHERE id=?1",
            [&record.request.run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let (proof, digest, state) = row.ok_or(WORDING.missing)?;
    if state != "allocated"
        || record.proof_hash != digest
        || encode(record)?.0 != encode(&decode::<Pending<I>>(&proof, &digest)?)?.0
    {
        return Err(WORDING.changed.into());
    }
    Ok(())
}
/// 音声を回収し終えた所有を `removed` にする。
pub(super) fn mark_removed(db: &Connection, run_id: &str) -> Result<(), String> {
    let changed = db
        .execute(
            "UPDATE runs SET state='removed' WHERE id=?1 AND state='allocated'",
            [run_id],
        )
        .map_err(|e| e.to_string())?;
    if changed != 1 {
        return Err("回収対象のテスト所有が変更されています".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // 共通化の前の定義。保存済みの台帳は sqlite_schema の本文を照合して開くので、1文字も変えない。
    const MACOS_BEFORE: &str = "
CREATE TABLE metadata(id INTEGER PRIMARY KEY CHECK(id=1),proof TEXT NOT NULL,hash TEXT NOT NULL);
CREATE TABLE runs(id TEXT PRIMARY KEY,proof TEXT NOT NULL,hash TEXT NOT NULL,state TEXT NOT NULL CHECK(state IN ('allocated','removed')));
CREATE TRIGGER metadata_fixed BEFORE UPDATE ON metadata BEGIN SELECT RAISE(ABORT,'capture test root is immutable'); END;
CREATE TRIGGER metadata_retained BEFORE DELETE ON metadata BEGIN SELECT RAISE(ABORT,'capture test root is retained'); END;
CREATE TRIGGER runs_fixed BEFORE UPDATE ON runs WHEN NEW.id!=OLD.id OR NEW.proof!=OLD.proof OR NEW.hash!=OLD.hash OR (OLD.state='removed' AND NEW.state!='removed') BEGIN SELECT RAISE(ABORT,'capture test ownership is immutable'); END;
CREATE TRIGGER runs_retained BEFORE DELETE ON runs BEGIN SELECT RAISE(ABORT,'capture test ownership is retained'); END;
";
    const WINDOWS_BEFORE: &str = "CREATE TABLE metadata(id INTEGER PRIMARY KEY CHECK(id=1),proof TEXT NOT NULL,hash TEXT NOT NULL); CREATE TABLE runs(id TEXT PRIMARY KEY,proof TEXT NOT NULL,hash TEXT NOT NULL,state TEXT NOT NULL CHECK(state IN ('allocated','removed'))); CREATE TRIGGER metadata_fixed BEFORE UPDATE ON metadata BEGIN SELECT RAISE(ABORT,'immutable root'); END; CREATE TRIGGER metadata_retained BEFORE DELETE ON metadata BEGIN SELECT RAISE(ABORT,'retained root'); END; CREATE TRIGGER runs_fixed BEFORE UPDATE ON runs WHEN NEW.id!=OLD.id OR NEW.proof!=OLD.proof OR NEW.hash!=OLD.hash OR (OLD.state='removed' AND NEW.state!='removed') BEGIN SELECT RAISE(ABORT,'immutable ownership'); END; CREATE TRIGGER runs_retained BEFORE DELETE ON runs BEGIN SELECT RAISE(ABORT,'retained ownership'); END;";

    fn stored(sql: &str) -> Schema {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(sql).unwrap();
        schema(&db).unwrap()
    }
    #[test]
    fn stored_tables_and_triggers_are_unchanged_on_both_platforms() {
        for (wording, before) in [(MACOS, MACOS_BEFORE), (WINDOWS, WINDOWS_BEFORE)] {
            let current = stored(&schema_sql(&wording));
            assert_eq!(current.len(), 6);
            assert_eq!(current, stored(before));
        }
    }
    fn ledger(removed: i64) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(&create_sql()).unwrap();
        db.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?1)
             INSERT INTO runs SELECT printf('run-%05d',i),'proof','hash','removed' FROM n",
            [removed],
        )
        .unwrap();
        db
    }
    fn runs(db: &Connection) -> (i64, String) {
        db.query_row("SELECT count(*),min(id) FROM runs", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap()
    }
    #[test]
    fn a_full_ledger_retires_only_old_removed_runs_and_keeps_its_format() {
        let below = ledger(RUN_LIMIT - 1);
        admit(&below, "new").unwrap();
        assert_eq!(runs(&below), (RUN_LIMIT - 1, "run-00001".into()));

        for count in [RUN_LIMIT, RUN_LIMIT + 1000] {
            let db = ledger(count);
            admit(&db, "new").unwrap();
            assert_eq!(
                runs(&db),
                (RUNS_KEPT, format!("run-{:05}", count - RUNS_KEPT + 1))
            );
            assert_eq!(schema(&db).unwrap(), expected_schema().unwrap());
            // 片付けの後も、行の削除は今までどおり止まる。
            assert!(db.execute("DELETE FROM runs", []).is_err());
        }
    }
    #[test]
    fn a_full_ledger_still_refuses_an_unfinished_test_and_a_used_id() {
        let db = ledger(RUN_LIMIT);
        assert!(admit(&db, "run-00001").is_err());
        db.execute(
            "INSERT INTO runs VALUES('left','proof','hash','allocated')",
            [],
        )
        .unwrap();
        assert!(admit(&db, "new").is_err());
        assert_eq!(runs(&db).0, RUN_LIMIT + 1);
    }
    #[test]
    fn a_saved_record_keeps_its_field_order_and_digest() {
        let record = Pending {
            schema_version: 1,
            request: crate::capture_test::tests::request(),
            directory: 1u8,
            lease: 2u8,
            proof_hash: "not saved".into(),
        };
        let (text, digest) = encode(&record).unwrap();
        let request = &record.request;
        assert_eq!(
            text,
            format!(
                r#"{{"schema_version":1,"request":{{"runId":{},"microphoneUid":{},"captureScope":{{"mode":"system","application":null}},"expectedImport":{}}},"directory":1,"lease":2}}"#,
                serde_json::to_string(&request.run_id).unwrap(),
                serde_json::to_string(&request.microphone_uid).unwrap(),
                serde_json::to_string(&request.expected_import).unwrap(),
            )
        );
        let read: Pending<u8> = decode(&text, &digest).unwrap();
        assert_eq!((read.lease, read.proof_hash.as_str()), (2, ""));
        assert!(decode::<Pending<u8>>(&text, "other").is_err());
    }

    // アプリ指定を削除する前の版がテスト中に終了して残した記録も、回収できるように読む。
    #[test]
    fn a_record_left_by_an_application_scope_test_is_still_read() {
        let text = r#"{"schema_version":1,"request":{"runId":"735027d4-a03e-43d3-830a-21e767dfaf88","microphoneUid":"usb","captureScope":{"mode":"application","application":{"pid":123,"bundleIdentifier":"com.example.browser","launchTimeUs":1791100000000001}},"expectedImport":{"token":null,"revision":0,"busy":false}},"directory":1,"lease":2}"#;
        let read: Pending<u8> = decode(text, &hash(text)).unwrap();
        assert_eq!(read.request.run_id, "735027d4-a03e-43d3-830a-21e767dfaf88");
        assert_eq!(read.request.microphone_uid, "usb");
        validate_request(&read.request).unwrap();
    }
}
