//! 最新ではなくなった文字起こしの中身の削除。
use super::separation::assign;
use super::*;
use mon_storage::test_support::{
    backup::with_prepared_restore, database::analysis_contents, diarization::foreign_key_error,
};

/// 解析の処理を待つジョブがなくなったときと同じ順に、後続の処理を進めてから整理する。
pub(super) fn clean(s: &Storage) -> usize {
    s.drain_post_analysis(&never()).unwrap();
    s.remove_superseded_transcripts(&never()).unwrap()
}
/// 中身（発言・話者・区間・手の割り当て・声の照合結果のどれか）が残っている解析版。
fn kept(s: &Storage) -> Vec<String> {
    analysis_contents(s)
        .into_iter()
        .filter_map(|(id, rows)| (rows > 0).then_some(id))
        .collect()
}

#[test]
fn only_the_latest_transcript_keeps_its_contents() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    assert_eq!(clean(&s), 0);
    separate_meeting(&s, &m);
    let revisions = analysis_contents(&s).len();
    let current = s.load_current_analysis_presentation(&m).unwrap().unwrap();
    assert!(kept(&s).len() > 1);

    assert_eq!(clean(&s), revisions - 1);
    assert_eq!(kept(&s), std::slice::from_ref(&current.analysis.id));
    // 解析版の行は残り、最新の文字起こしは変わらない。
    assert_eq!(analysis_contents(&s).len(), revisions);
    let after = s.load_current_analysis_presentation(&m).unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(&after).unwrap(),
        serde_json::to_value(&current).unwrap()
    );
    assert!(foreign_key_error(&s).is_none());
    assert_eq!(clean(&s), 0);
    // 開き直しても同じ。
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    assert_eq!(kept(&s), [current.analysis.id]);
    assert_eq!(clean(&s), 0);
}

#[test]
fn removal_stops_when_asked_and_continues_next_time() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    separate_meeting(&s, &m);
    let total = analysis_contents(&s).len() - 1;
    assert!(total > 1);
    s.drain_post_analysis(&never()).unwrap();
    let asked = std::cell::Cell::new(0);
    let stopping = || asked.replace(asked.get() + 1) == 1;
    assert_eq!(s.remove_superseded_transcripts(&stopping).unwrap(), 1);
    assert_eq!(clean(&s), total - 1);
}

#[test]
fn contents_stay_while_processing_is_unfinished_or_can_be_retried() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    let flow = run_separation(&s, &m, None);
    // 反映を待つ話者分離がある間は、結果も入力も消さない。
    let all = kept(&s);
    assert_eq!(clean(&s), 0);
    publish(&s, &flow).unwrap().published_for_test().unwrap();
    assert!(clean(&s) > 0);

    // 失敗した話者分離の入力は、次に成功するまで残す。
    std::fs::write(root.path().join("fail-diarization"), b"fail").unwrap();
    analysis_flow::separate(&s, &separation_request(&s, &m, None), &never()).unwrap();
    advance(&s);
    assert_eq!(clean(&s), 0);
    // 話者分離の入力は、開始時に作る固定の版。
    let input = kept(&s).pop().unwrap();
    assert!(!all.contains(&input));
    let job = s.acquire_local_inference_job().unwrap().unwrap();
    assert!(diarization::process(&s, &job.id, &never(), &|_| {}).is_err());
    s.finish_job(&job.id, 0, "failed", Some("diarization_failed"))
        .unwrap();
    advance(&s);
    clean(&s);
    assert!(kept(&s).contains(&input));
    std::fs::remove_file(root.path().join("fail-diarization")).unwrap();
    let current = separate_meeting(&s, &m);
    clean(&s);
    assert_eq!(kept(&s), [current]);
}

#[test]
fn a_draft_keeps_the_transcript_it_is_based_on() {
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    let text = transcribe_meeting(&s, &m);
    assign(&s, &m, Some("佐藤"), None);
    clean(&s);
    assert!(kept(&s).contains(&text));
    let current = separate_meeting(&s, &m);
    clean(&s);
    assert_eq!(kept(&s), [current]);
}

#[test]
fn a_cleaned_meeting_can_be_backed_up_restored_and_deleted() {
    use mon_storage::storage::deletion::operations;
    let root = tempfile::tempdir().unwrap();
    let (s, m) = fixture(root.path());
    transcribe_meeting(&s, &m);
    separate_meeting(&s, &m);
    assert!(clean(&s) > 0);
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("cleaned.monbackup");
    s.create_backup_archive(&path, &never()).unwrap();
    with_prepared_restore(&path, output.path(), |restore| {
        let target = tempfile::tempdir().unwrap();
        let restored = Storage::open(target.path().into()).unwrap();
        restore.publish(&restored).unwrap();
        let meeting = restored.list_meetings().unwrap().remove(0).id;
        let text = |s: &Storage, m: &str| {
            let view = s.load_current_analysis(m).unwrap().unwrap();
            view.utterances
                .iter()
                .map(|u| u.effective_text.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(text(&restored, &meeting), text(&s, &m));
        assert!(separated(&restored, &meeting));
        assert_eq!(clean(&restored), 0);
    });

    let controller = mon_admission::Admission::default();
    let lease = controller
        .begin_data_maintenance(false, false, &never())
        .unwrap();
    let mut deletion = operations::Prepared::fresh(&s, &m, &never()).unwrap();
    let confirmation = deletion.preview().confirmation_id;
    let done = deletion
        .execute(&s, &lease, &confirmation, true, &never(), &|_| {})
        .unwrap();
    assert!(done.deleted);
    assert!(analysis_contents(&s).is_empty());
}
