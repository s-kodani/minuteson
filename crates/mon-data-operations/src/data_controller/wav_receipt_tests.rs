//! 確定記録の起動後の整理と、実際の受付・確認画面・削除との組み合わせ。
use super::*;
use crate::storage::test_support::{never_cancelled, supersession_marker_reads};
use crate::wav_receipt_maintenance::run;
use mon_admission::Admission as AnalysisController;
use mon_storage::test_support::wav_receipts::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::thread::JoinHandle;

struct App {
    storage: Arc<Storage>,
    analysis: Arc<AnalysisController>,
    data: Arc<DataController>,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    root: tempfile::TempDir,
}

impl App {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::open(root.path().join("store")).unwrap());
        Self {
            root,
            storage,
            analysis: Arc::default(),
            data: Arc::default(),
        }
    }

    /// 以前の版で保存され、確定記録が残っている会議。会議 ID の順に並べる。
    fn existing(&self, count: usize, blocks: u32) -> Vec<Capture> {
        let mut captures: Vec<_> = (0..count)
            .map(|_| {
                let capture = record(&self.storage, blocks, 160);
                register_without_retirement(&self.storage, &capture);
                capture
            })
            .collect();
        captures.sort_by(|a, b| a.meeting_id.cmp(&b.meeting_id));
        captures
    }

    fn housekeeping(&self, stopped: &impl Fn() -> bool) -> u64 {
        run(&self.storage, &self.analysis, &self.data, stopped, &|_| {}).unwrap()
    }

    /// 整理を1回行い、行とファイルを調べた会議を数える。
    fn examined(&self) -> usize {
        let before = examinations();
        self.housekeeping(&|| false);
        examinations() - before
    }

    fn retired(&self) -> BTreeSet<String> {
        self.storage.retired_wav_receipt_meetings().unwrap()
    }

    fn reopen(self) -> Self {
        let Self { root, storage, .. } = self;
        drop(Arc::into_inner(storage).expect("storage is still in use"));
        let storage = Arc::new(Storage::open(root.path().join("store")).unwrap());
        Self {
            root,
            storage,
            analysis: Arc::default(),
            data: Arc::default(),
        }
    }

    fn delete_meeting(&self, meeting: &str) {
        let (started, _, previous) = self.data.begin(Kind::Deletion).unwrap();
        let lease = self
            .analysis
            .begin_meeting_deletion(&self.storage, meeting)
            .unwrap();
        let ready = self
            .data
            .finish(
                started.token.as_deref().unwrap(),
                Work::Deletion(meeting.to_owned(), false, previous).run_admitted(
                    &self.storage,
                    &never_cancelled,
                    &|_| {},
                    Some(&lease),
                ),
            )
            .unwrap();
        let preview = ready.deletion_preview.as_ref().unwrap_or_else(|| {
            panic!("deletion preview: {:?}", ready.error_message);
        });
        let request = Request {
            token: ready.token.clone().unwrap(),
            confirmation_id: preview.confirmation_id.clone(),
            action: if preview.unregistered_count > 0 {
                Action::DeleteIncludingUnregistered
            } else {
                Action::Publish
            },
        };
        let (work, _, started) = self.data.begin_request(request).unwrap().unwrap();
        let done = self
            .data
            .finish(
                started.token.as_deref().unwrap(),
                work.run_admitted(&self.storage, &never_cancelled, &|_| {}, Some(&lease)),
            )
            .unwrap();
        assert!(
            done.deletion_receipt.as_ref().is_some_and(|r| r.deleted),
            "{:?}",
            done.error_message
        );
        self.storage.release_meeting_deletion(meeting).unwrap();
        drop(lease);
        assert!(self.storage.get_meeting(meeting).unwrap().is_none());
    }

    fn delete_audio(&self, meeting: &str) {
        let lease = self
            .analysis
            .begin_data_maintenance(false, false, &never_cancelled)
            .unwrap();
        crate::storage::test_support::delete_meeting_audio_with_admission(
            &self.storage,
            meeting,
            &lease,
        )
        .unwrap();
    }
}

fn ids(captures: &[Capture]) -> BTreeSet<String> {
    captures
        .iter()
        .map(|capture| capture.meeting_id.clone())
        .collect()
}

fn left(captures: &[Capture]) -> Vec<usize> {
    captures
        .iter()
        .map(|capture| receipts(&capture.base).len())
        .collect()
}

#[test]
fn startup_housekeeping_retires_registered_meetings_without_taking_over_the_app() {
    let app = App::new();
    let captures = app.existing(2, 4);
    let unfinished = record(&app.storage, 2, 160);
    let observed = Cell::new(false);

    assert_eq!(
        app.housekeeping(&|| {
            if receipts(&captures[0].base).len() < 4 && !observed.replace(true) {
                // データ操作の開始を無効にせず、削除の待機表示も出さない。
                assert_eq!(app.analysis.data_operation_blocker_kind().unwrap(), None);
                assert!(!app
                    .analysis
                    .notice_storage_busy(Some(&captures[0].meeting_id)));
                let availability = app
                    .storage
                    .meeting_deletion_availability(&[captures[0].meeting_id.clone()])
                    .unwrap();
                assert!(availability[0].available, "{:?}", availability[0].blockers);
                // 別の会議の録音は並行できる。
                app.storage
                    .begin_meeting_work(&unfinished.meeting_id, "recording", None)
                    .unwrap();
            }
            false
        }),
        8
    );

    assert!(observed.get());
    assert_eq!(left(&captures), [0, 0]);
    assert_eq!(receipts(&unfinished.base), [1, 2]);
    assert_eq!(app.housekeeping(&|| false), 0);
    let app = app.reopen();
    for capture in &captures {
        app.storage
            .verify_canonical_audio(&capture.meeting_id, &never_cancelled)
            .unwrap();
    }
}

#[test]
fn opened_confirmation_stops_housekeeping_until_it_is_closed() {
    let app = App::new();
    let captures = app.existing(2, 6);
    let confirmation: RefCell<Option<JoinHandle<()>>> = RefCell::new(None);
    let meeting = captures[0].meeting_id.clone();

    let removed =
        app.housekeeping(&|| {
            if receipts(&captures[0].base).len() <= 4 && confirmation.borrow().is_none() {
                // 利用者が削除の確認画面を開く。画面と同じ順に受け付ける。
                let (started, _, previous) = app.data.begin(Kind::Deletion).unwrap();
                let (storage, analysis, data, meeting) = (
                    app.storage.clone(),
                    app.analysis.clone(),
                    app.data.clone(),
                    meeting.clone(),
                );
                *confirmation.borrow_mut() =
                    Some(std::thread::spawn(move || {
                        let lease = analysis.begin_meeting_deletion(&storage, &meeting).unwrap();
                        let completion = Work::Deletion(meeting.clone(), false, previous)
                            .run_admitted(&storage, &never_cancelled, &|_| {}, Some(&lease));
                        data.finish(started.token.as_deref().unwrap(), completion)
                            .unwrap();
                        storage.release_meeting_deletion(&meeting).unwrap();
                        drop(lease);
                    }));
            }
            false
        });
    confirmation.into_inner().unwrap().join().unwrap();

    assert_eq!(removed, 2);
    assert_eq!(left(&captures), [4, 6]);
    let ready = app.data.snapshot().unwrap();
    assert_eq!(ready.phase, "ready", "{:?}", ready.error_message);
    // 確認画面が開いている間は整理せず、確認した内容のまま実行できる。
    assert_eq!(app.housekeeping(&|| false), 0);
    assert_eq!(left(&captures), [4, 6]);
    let preview = ready.deletion_preview.unwrap();
    let request = Request {
        token: ready.token.clone().unwrap(),
        confirmation_id: preview.confirmation_id,
        action: if preview.unregistered_count > 0 {
            Action::DeleteIncludingUnregistered
        } else {
            Action::Publish
        },
    };
    let (work, _, started) = app.data.begin_request(request).unwrap().unwrap();
    assert_eq!(app.housekeeping(&|| false), 0);
    let lease = app
        .analysis
        .begin_meeting_deletion(&app.storage, &meeting)
        .unwrap();
    let done = app
        .data
        .finish(
            started.token.as_deref().unwrap(),
            work.run_admitted(&app.storage, &never_cancelled, &|_| {}, Some(&lease)),
        )
        .unwrap();
    assert!(
        done.deletion_receipt.is_some_and(|r| r.deleted),
        "{:?}",
        done.error_message
    );
    app.storage.release_meeting_deletion(&meeting).unwrap();
    drop(lease);

    // 画面を閉じた後は、残りの会議を整理する。
    assert_eq!(app.housekeeping(&|| false), 6);
    assert_eq!(receipts(&captures[1].base), Vec::<u32>::new());
}

#[test]
fn deletion_reservation_stops_the_meeting_and_housekeeping_resumes_it() {
    let app = App::new();
    let captures = app.existing(2, 6);
    let meeting = captures[0].meeting_id.clone();
    let reservation = RefCell::new(None);
    let requested = Cell::new(false);

    let removed = app.housekeeping(&|| {
        if receipts(&captures[0].base).len() <= 4 && !requested.replace(true) {
            let (storage, analysis, target) =
                (app.storage.clone(), app.analysis.clone(), meeting.clone());
            *reservation.borrow_mut() = Some(std::thread::spawn(move || {
                analysis.begin_meeting_deletion(&storage, &target)
            }));
            while !app.analysis.notice_storage_paused(Some(&meeting)) {
                std::thread::yield_now();
            }
        }
        false
    });
    let lease = reservation
        .into_inner()
        .unwrap()
        .join()
        .unwrap()
        .expect("housekeeping did not yield to the deletion");

    // 予約した会議は途中で止め、ほかの会議は続ける。
    assert_eq!(removed, 2 + 6);
    assert_eq!(left(&captures), [4, 0]);
    assert_eq!(app.housekeeping(&|| false), 0);
    assert_eq!(left(&captures), [4, 0]);
    app.storage.release_meeting_deletion(&meeting).unwrap();
    drop(lease);

    let app = app.reopen();
    assert_eq!(app.housekeeping(&|| false), 4);
    assert_eq!(left(&captures), [0, 0]);
}

#[test]
fn data_maintenance_and_shutdown_stop_housekeeping_until_a_later_run() {
    for shutdown in [false, true] {
        let app = App::new();
        let captures = app.existing(2, 6);
        let reservation = RefCell::new(None);
        let requested = Cell::new(false);

        let removed = app.housekeeping(&|| {
            if receipts(&captures[0].base).len() <= 4 && !requested.replace(true) {
                if shutdown {
                    app.analysis.begin_exit().unwrap();
                } else {
                    let analysis = app.analysis.clone();
                    *reservation.borrow_mut() = Some(std::thread::spawn(move || {
                        analysis.begin_data_maintenance_wait(false, false, &never_cancelled)
                    }));
                    while !app.analysis.notice_storage_paused(None) {
                        std::thread::yield_now();
                    }
                }
            }
            false
        });

        assert_eq!(removed, 2);
        assert_eq!(left(&captures), [4, 6]);
        match reservation.into_inner() {
            Some(waiting) => {
                let lease = waiting
                    .join()
                    .unwrap()
                    .expect("housekeeping did not yield to data maintenance");
                assert_eq!(app.housekeeping(&|| false), 0);
                drop(lease);
            }
            None => {
                assert_eq!(app.housekeeping(&|| false), 0);
                app.analysis.abort_shutdown();
            }
        }
        assert_eq!(left(&captures), [4, 6]);
        assert_eq!(app.housekeeping(&|| false), 10);
        assert_eq!(left(&captures), [0, 0]);
    }
}

#[test]
fn busy_meetings_and_pending_deletions_are_left_for_a_later_run() {
    let app = App::new();
    let captures = app.existing(3, 3);
    {
        // 音声削除を確定した後、実行前に終了した状態。
        let lease = app
            .analysis
            .begin_data_maintenance(false, false, &never_cancelled)
            .unwrap();
        use crate::storage::deletion::audio;
        let census =
            audio::Census::capture(&app.storage, &captures[1].meeting_id, &never_cancelled)
                .unwrap();
        audio::intent::prepare(
            &app.storage,
            &uuid::Uuid::new_v4().to_string(),
            &census,
            audio::intent::Policy {
                include_unregistered_audio: true,
                retain_unclassified: true,
            },
            &lease,
            &never_cancelled,
        )
        .unwrap();
    }
    let app = app.reopen();
    assert!(!app.storage.data_write_blocked());
    let working = app
        .storage
        .begin_meeting_work(&captures[0].meeting_id, "job", None)
        .unwrap();

    assert_eq!(app.housekeeping(&|| false), 3);
    assert_eq!(left(&captures), [3, 3, 0]);
    // 作業中と削除の保留中の会議は、済みにしない。
    assert_eq!(app.retired(), ids(&captures[2..]));

    drop(working);
    let app = app.reopen();
    assert_eq!(app.housekeeping(&|| false), 3);
    assert_eq!(left(&captures), [0, 3, 0]);
    let mut done = ids(&captures);
    done.remove(&captures[1].meeting_id);
    assert_eq!(app.retired(), done);
}

#[test]
fn meetings_recorded_as_done_are_not_examined_again() {
    for count in [1, 3] {
        let app = App::new();
        let captures = app.existing(count, 2);
        assert_eq!(app.examined(), count);
        assert_eq!(app.retired(), ids(&captures));
        let app = app.reopen();
        assert_eq!(app.examined(), 0);

        // 保存の直後に整理できた録音は、次の起動で1回だけ調べる。
        let saved = record(&app.storage, 2, 160);
        save(&app.storage, &saved);
        assert!(receipts(&saved.base).is_empty());
        // 整理が途切れた録音は、次の起動で整理する。
        let cut_short = record(&app.storage, 2, 160);
        register_without_retirement(&app.storage, &cut_short);
        let app = app.reopen();
        assert_eq!(app.examined(), 2);
        assert!(receipts(&cut_short.base).is_empty());
        assert_eq!(app.retired().len(), count + 2);
        assert_eq!(app.examined(), 0);

        // 削除した会議は、次の起動で記録から外れる。
        app.delete_meeting(&saved.meeting_id);
        let app = app.reopen();
        assert_eq!(app.examined(), 0);
        assert_eq!(app.retired().len(), count + 1);
        assert!(!app.retired().contains(&saved.meeting_id));
    }
}

#[test]
fn a_meeting_that_keeps_failing_does_not_keep_the_others_unrecorded() {
    let app = App::new();
    let captures = app.existing(2, 2);
    std::fs::write(captures[0].base.join("wav-00000002.json"), b"{}").unwrap();

    assert_eq!(app.examined(), 2);
    assert_eq!(app.retired(), ids(&captures[1..]));
    let app = app.reopen();
    assert_eq!(app.examined(), 1);
    assert_eq!(left(&captures), [2, 0]);
}

#[test]
fn a_pass_stopped_midway_continues_with_the_remaining_meetings() {
    let app = App::new();
    let captures = app.existing(3, 2);

    assert_eq!(
        app.housekeeping(&|| receipts(&captures[0].base).is_empty()),
        2
    );
    assert_eq!(app.retired(), ids(&captures[..1]));

    let app = app.reopen();
    assert_eq!(app.examined(), 2);
    assert_eq!(left(&captures), [0, 0, 0]);
    assert_eq!(app.retired(), ids(&captures));
}

#[test]
fn audio_and_meeting_deletion_work_after_receipts_are_retired() {
    let app = App::new();
    let saved = record(&app.storage, 3, 160);
    save(&app.storage, &saved);
    let whole = record(&app.storage, 3, 160);
    save(&app.storage, &whole);
    assert!(receipts(&saved.base).is_empty() && receipts(&whole.base).is_empty());
    let app = app.reopen();

    app.delete_audio(&saved.meeting_id);
    assert!(!saved.base.join("recording.wav").exists());
    app.delete_meeting(&whole.meeting_id);
    let app = app.reopen();
    app.delete_meeting(&saved.meeting_id);
    assert!(app.storage.list_meetings().unwrap().is_empty());
}

#[test]
fn a_meeting_whose_audio_was_deleted_still_gives_up_its_receipts() {
    let app = App::new();
    let captures = app.existing(1, 3);
    let meeting = captures[0].meeting_id.clone();
    app.delete_audio(&meeting);
    assert_eq!(receipts(&captures[0].base), [1, 2, 3]);

    assert_eq!(app.housekeeping(&|| false), 3);

    // 削除済みの状態は、再起動後もバックアップと会議の削除で成り立つ。
    let app = app.reopen();
    assert!(!app.storage.data_write_blocked());
    let output = tempfile::tempdir().unwrap();
    app.storage
        .create_backup_archive(&output.path().join("deleted.monbackup"), &never_cancelled)
        .unwrap();
    app.delete_meeting(&meeting);
}

// 起動とバックアップは削除の記録を1件ずつ確かめる。引き継ぎの記録は記録の数だけ読み直さない。
#[test]
fn supersession_records_are_read_a_fixed_number_of_times() {
    let reads = |count: usize| {
        let app = App::new();
        let captures = app.existing(count + 1, 1);
        for capture in &captures {
            app.delete_audio(&capture.meeting_id);
        }
        // 会議ごと削除した会議の音声削除の記録は、引き継ぎの記録から引く。
        app.delete_meeting(&captures[0].meeting_id);
        let before = supersession_marker_reads();
        let app = app.reopen();
        let startup = supersession_marker_reads() - before;
        assert!(!app.storage.data_write_blocked());
        let output = tempfile::tempdir().unwrap();
        let before = supersession_marker_reads();
        app.storage
            .create_backup_archive(&output.path().join("deleted.monbackup"), &never_cancelled)
            .unwrap();
        (startup, supersession_marker_reads() - before)
    };
    let one = reads(1);
    assert!(one.0 > 0 && one.1 > 0, "{one:?}");
    assert_eq!(reads(4), one);
}

#[test]
fn backup_and_additive_restore_need_no_receipts() {
    let app = App::new();
    let saved = record(&app.storage, 3, 160);
    save(&app.storage, &saved);
    let existing = app.existing(1, 3);
    let output = tempfile::tempdir().unwrap();
    let archive = output.path().join("receipts.monbackup");
    app.storage
        .create_backup_archive(&archive, &never_cancelled)
        .unwrap();

    // 追加復元と、空の保存先への復元の両方で正本を使える。
    // 公開は展開した音声を保存先へ移すので、保存先ごとに準備する。
    let restore_into = |storage: &Storage| {
        mon_storage::test_support::backup::with_prepared_restore(
            &archive,
            output.path(),
            |restore| restore.publish(storage).unwrap(),
        );
    };
    restore_into(&app.storage);
    let target = tempfile::tempdir().unwrap();
    let restored = Storage::open(target.path().into()).unwrap();
    restore_into(&restored);
    for storage in [&*app.storage, &restored] {
        for meeting in storage.list_meetings().unwrap() {
            storage
                .verify_canonical_audio(&meeting.id, &never_cancelled)
                .unwrap();
        }
    }
    assert_eq!(restored.list_meetings().unwrap().len(), 2);
    assert!(restored.wav_receipt_meetings().unwrap().is_empty());
    assert_eq!(app.storage.list_meetings().unwrap().len(), 4);
    let mut originals = vec![saved.meeting_id.clone(), existing[0].meeting_id.clone()];
    originals.sort();
    assert_eq!(app.storage.wav_receipt_meetings().unwrap(), originals);
    assert_eq!(app.housekeeping(&|| false), 3);
    assert_eq!(left(&existing), [0]);
}
