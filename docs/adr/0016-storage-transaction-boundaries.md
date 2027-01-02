---
type: ADR
title: "ADR 0016 Storage分割で維持するトランザクションと削除フェンス"
description: "Storageの責務を分ける前に、ジョブの確定、削除、バックアップ、復元、保存先切替の境界を定める。"
tags: [storage, sqlite, jobs, deletion, recovery]
status: stable
sources:
  - resource: "https://github.com/s-kodani/minuteson/blob/062caa06290c271116fa47d0654bf06e6c702124/app/src-tauri/src/storage.rs"
  - resource: "https://github.com/s-kodani/minuteson/blob/062caa06290c271116fa47d0654bf06e6c702124/app/src-tauri/src/storage/jobs.rs"
  - resource: "https://github.com/s-kodani/minuteson/blob/062caa06290c271116fa47d0654bf06e6c702124/app/src-tauri/src/storage/deletion/fence.rs"
  - resource: "https://github.com/s-kodani/minuteson/blob/062caa06290c271116fa47d0654bf06e6c702124/app/src-tauri/src/storage/backup/publication.rs"
  - resource: "https://github.com/s-kodani/minuteson/blob/062caa06290c271116fa47d0654bf06e6c702124/app/src-tauri/src/bootstrap/placement/activation.rs"
  - resource: "https://github.com/s-kodani/minuteson/blob/062caa06290c271116fa47d0654bf06e6c702124/app/src-tauri/src/analysis_worker/job_context.rs"
---

# ADR 0016 Storage分割で維持するトランザクションと削除フェンス

## 背景

`Storage` は会議DBの接続とmutex、キャッシュ、削除フェンス、起動時のデータ回復をまとめて所有しています。分割前の `impl Storage` は69ファイルに71ブロックあり、うち2ブロックはFLAC関連のテスト専用です。主な責務による内訳は、DBと業務処理が51ファイル53ブロック、キャッシュと再生が5ファイル5ブロック、削除と受付が2ファイル2ブロック、バックアップと追加復元が6ファイル6ブロック、起動と再配置が5ファイル5ブロックです。`jobs.rs` と `transcription.rs` に各2ブロックあります。1つの操作が複数の責務にまたがる場合があります。

## 決定

Tauri stateには `Storage` をファサードとして残します。ジョブと会議に固定された `JobContext` の限定操作を使い、runnerへの `&Storage` の公開は引き続き禁止します。公開IPC、保存形式、ジョブの状態機械を維持します。

現行の会議DB接続とmutexを将来の `MeetingDb` が所有し、機能にまたがる書込みでは呼出側が開始した同一トランザクションを `JobStore` の内部操作に渡します。以下の表に、維持する確定境界と対応するテストを示します。

### ジョブの受付と結果確定

| 操作 | 確定境界 | 対応するテスト |
| --- | --- | --- |
| 受付・取得・停止・再開 | `processing_jobs` の状態を更新します。取得・再開では同じトランザクション内で対象の状態や必要な固定入力・再開位置を検証します。停止要求はmutex内の単一更新です。 | `job_pauses_at_checkpoint_and_recording_blocks_resume`、`running_job_is_interrupted_on_reopen_and_corrupt_checkpoint_blocks_resume`（[tests.rs](../../crates/mon-storage/src/storage/jobs/tests.rs)） |
| チェックポイント・再試行 | チェックポイント追加と `processing_jobs` の処理済み単位・状態の更新を同じImmediateトランザクションで確定します。再試行は新しいジョブ行と引き継ぐ `job_checkpoints` を同時に確定します。 | `checkpoint_insert_and_job_update_roll_back_together`（[tests.rs](../../crates/mon-storage/src/storage/jobs/tests.rs)）、`retry_rollback_and_sql_guards_preserve_provenance`（[retry_tests.rs](../../crates/mon-storage/src/storage/jobs/retry_tests.rs)） |
| 機能別の受付 | 固定入力と `processing_jobs` の受付行を同時に確定します。話者分離・議事録生成の固定解析版と `analysis_input_snapshots`、該当する `analysis_flows` または `post_analysis_intents` の更新も呼出側の同じトランザクションに含めます。 | `durable_units_pause_resume_and_publish_a_candidate_without_replacing_edits`（[文字起こし](../../crates/mon-storage/src/storage_integration_tests/retained/transcription_tests.rs)）、`fixed_snapshot_enqueue_and_candidate_success_are_atomic`（[話者分離](../../crates/mon-integration-tests/src/storage_integration_tests/diarization.rs)）、`job_registration_and_intent_acknowledgement_are_atomic`（[後続処理](../../crates/mon-storage/src/storage/post_analysis.rs)） |
| 文字起こし・話者分離の候補確定 | `analysis_revisions`、`speakers`、`speaker_segments`、`utterances`、`utterance_speakers` と、`processing_jobs` の成功・出力IDを同じImmediateトランザクションで確定します。 | `user_pause_is_not_resumed_by_recording_and_candidate_completion_is_atomic`（[文字起こし](../../crates/mon-storage/src/storage_integration_tests/retained/transcription_tests.rs)）、`fixed_snapshot_enqueue_and_candidate_success_are_atomic`（[話者分離](../../crates/mon-integration-tests/src/storage_integration_tests/diarization.rs)） |
| 議事録生成の確定 | 固定入力と保存先の版を再照合し、`minutes_markdown` と `processing_jobs` の成功を同じImmediateトランザクションで確定します。 | `generation_commit_failure_rolls_back_body_and_success_after_both_sql_updates`（[議事録](../../crates/mon-storage/src/storage/minutes_markdown_tests.rs)） |
| 声紋登録・照合の確定 | 登録では `voice_people`、`voice_samples`、`voice_sample_audio`、`voice_audio_operations` の配置記録の解消を含めます。登録・照合の種別に応じて `voice_matches` と `working_drafts` を更新し、`job_checkpoints` と `processing_jobs` の成功までを同時に確定します。登録音声のファイル配置には、先に別の確定点で保存した所有記録を使います。 | `registration_and_completion_are_atomic_and_reject_empty_and_cancelled_results`（[声紋](../../crates/mon-storage/src/storage/voice.rs)） |
| 話者補完と後続処理 | 補完で変わる解析版と発言割当、`meetings.current_analysis_id`、`working_drafts`、`job_checkpoints`、`processing_jobs` の成功と `post_analysis_intents` の進行を同じトランザクションで確定します。確定後に後続処理を進め、通知では `processing_jobs`、`job_checkpoints`、種別ごとの結果を単一のDeferredトランザクションで照合します。 | `publication_failure_rolls_back_all_rows_and_receipts`（[補完](../../crates/mon-integration-tests/src/storage_integration_tests/speaker_completion.rs)）、`completion_publication_commits_the_next_intent_before_any_callback_or_restart`（[後続処理](../../crates/mon-storage/src/storage/post_analysis.rs)）、`notification_output_checks_exact_hash_and_ownership_beyond_visible_candidate_history`（[通知](../../crates/mon-storage/src/storage/jobs/tests.rs)） |

### 削除フェンスと削除の進行

| 操作 | 順序と確定境界 | 対応するテスト |
| --- | --- | --- |
| 会議・音声・モデルの同意 | 操作に応じた予約やリース、対象と所有証拠を照合します。接続mutex下のImmediateトランザクションで `maintenance_operations` と `maintenance_paths` を確定してからフェンスを有効にします。会議削除は `Writer` の解放時、音声・モデル削除は `arm` でSQLiteの書込制限を適用し、いずれも接続mutexの解放より先に完了します。同意のコミット前に取り消した場合は記録を巻き戻し、書込みとバックアップ受付を再開できます。 | `deletion_consent_commit_fences_writes_and_backup_only_after_success`、`deletion_intent_sigkill_during_paths_before_commit_and_after_commit_is_atomic_and_readable`（[会議](../../crates/mon-storage/src/storage/deletion/intent_tests.rs)）、`audio_consent_commit_wins_late_cancel_and_panic_keeps_durable_fence`（[音声](../../crates/mon-storage/src/storage_integration_tests/retained/deletion/audio_intent_tests.rs)）、`model_deletion_consent_cancellation_rolls_back_header_and_every_chunk`（[モデル](../../crates/mon-storage/src/storage_integration_tests/retained/deletion/model_intent_tests.rs)） |
| 特権 `Writer` の開始・終了 | 接続mutex内で接続の同一性、自動コミット状態、起動・保守の制限、対象の実体を確認します。準備済み文のキャッシュを破棄してから、対象フェーズの間だけSQLite authorizerと会議予約のトリガー保護を解除します。解放時は開いているトランザクションを巻き戻し、外部キー・トリガー・実体・未完了記録を再確認します。必要な音声状態を正規化し、予約保護とauthorizerを復帰してから `writing` を解除します。検証失敗時は書込みを閉じます。 | `deletion_fence_invalidates_cached_writes_at_confirmation_and_writes_prepared_inside_privileged_scope`、`deletion_fence_writer_rolls_back_open_transaction_and_reinstates_guards_on_drop`、`deletion_fence_guard_failure_stays_fail_closed_until_reopen`（[フェンス](../../crates/mon-storage/src/storage/deletion/fence_tests.rs)） |
| 会議のファイル・DB行削除 | ファイル処理は永続進捗を記録してから実行し、ファイル処理の完了確認後にDB行の削除へ進みます。同じトランザクションで [`TARGETS` の依存順](../../crates/mon-storage/src/storage/deletion/database.rs)に削除し、該当する音声削除の引継ぎ記録と `maintenance_operations` の `cleanup` への進行を確定します。DBの消去確認はその後に行い、完了状態を別に確定します。 | `compound_deletion_requires_files_then_purges_fixed_rows_replays_and_refuses_recreated_content`、`compound_deletion_cancel_before_row_commit_rolls_back_rows_and_progress_together`（[会議削除](../../crates/mon-storage/src/storage/deletion/completion_tests.rs)） |
| 音声・モデル削除の完了 | 音声はファイル処理後に `file_assets`、`audio_chunks`、`audio_tracks` の可用性と `maintenance_operations` の完了を同時に確定します。モデルはファイル処理の確認と進捗を `maintenance_operations` に記録し、モデル登録・設定・ジョブの履歴を保持します。 | `each_precommit_cancel_rolls_back_all_availability_and_progress_not_deleted_files`（[音声](../../crates/mon-storage/src/storage_integration_tests/retained/deletion/audio_completion_tests.rs)）、`model_deletion_body_removes_only_fixed_package_and_preserves_cpu_profiles_jobs_settings`、`model_deletion_body_cancellation_and_cold_resume_at_every_journal_boundary`（[モデル](../../crates/mon-storage/src/storage_integration_tests/retained/deletion/model_removal_tests.rs)） |
| 起動時の保護 | 未完了記録を分類し、全体の書込制限または会議・音声の範囲別の制限を入れてから、回復できる範囲を選びます。対象が不明なときは書込みを閉じ、全体の可変回復を保留した場合は記録を解決した後も再起動を求めます。 | `deletion_fence_cold_open_recovers_unrelated_rows_and_protects_target_until_resolved`、`deletion_fence_unknown_pending_manifest_still_blocks_startup_writes_without_adopting_targets`（[フェンス](../../crates/mon-storage/src/storage/deletion/fence_tests.rs)） |

### バックアップ・追加復元・再配置

| 操作 | 順序と確定境界 | 対応するテスト |
| --- | --- | --- |
| バックアップ | 音声登録のmutexを取得し、次いで会議DBの接続mutex下で予約・未完了削除・進行中の処理・保存先の実体を確認します。読取専用authorizerと保守状態を設定し、SQLite Online Backupを使ってコミット済みWALを含む私有DB像を得ます。可搬化は別DBで行い、アーカイブは検証後にファイルとして公開します。 | `wal_snapshot_preserves_all_rows_markdown_transcript_edits`、`maintenance_blocks_all_mutations_and_cached_writes_but_keeps_reads_available`、`active_recording_import_export_track_building_or_ai_job_cannot_start_backup`（[バックアップ](../../crates/mon-storage/src/storage/backup_tests.rs)） |
| 追加復元の予約とファイル配置 | 保守状態と接続mutexを保持し、先に `restore_batches` と `restore_identity_maps` をImmediateトランザクションで確定します。その後 `maintenance_operations` と `maintenance_paths` に配置対象を予約します。フォルダーは作るたびに所有証拠を確定します。ファイルは移しても実体が変わらないので、1つ目を移す前に全ての所有証拠を1回で確定してから移します。置いたものの親フォルダーの同期は、公開のトランザクションの前に1回ずつ行います。停電の後に残りうるのは「記録があって実体が無い」状態で、回収では無いものとして扱います。「実体があって記録が無い」状態は、作ってから記録するまでの空のフォルダー1つだけで、所有を確かめられないので残して要確認にします。作業領域の片付けは、全てを消して親フォルダーを同期した後に、消した記録を1回で確定します。 | `restore_publication_cancellation_after_install_or_append_rolls_back_only_owned_additions`、`restore_crashed_around_the_ownership_batch_is_removed_at_the_next_start`、`restore_crashed_before_recording_a_new_folder_keeps_only_that_empty_folder`（[追加復元](../../crates/mon-storage/src/storage/backup/publication/tests.rs)）、`the_syncs_and_commits_of_an_additive_restore_do_not_grow_with_the_number_of_files`（[同期と確定の回数](../../crates/mon-storage/src/storage/backup/operations/tests.rs)）、`scratch_crashed_between_removal_and_its_record_finishes_at_the_next_start`（[作業領域](../../crates/mon-storage/src/storage/backup/scratch/tests.rs)） |
| 追加復元の公開 | 別のImmediateトランザクションで会議と可搬の子行、復元由来、`restore_batches` の `published`、`maintenance_operations` の完了、該当する削除済み音声の履歴を確定します。COMMITの応答が不明なときはバッチ状態と自動コミット状態を照合し、不明のままなら配置物を保持して書込みを停止します。 | `restore_publication_adds_sealed_meetings_files_atomically_and_retries_once`、`restore_publication_commit_failure_rolls_back_meetings_and_batch_and_removes_new_files`（[追加復元](../../crates/mon-storage/src/storage/backup/publication/tests.rs)）、`deleted_audio_publication_commit_failure_rolls_back_unavailable_marker_and_preserves_reservation_for_retry`（[削除済み音声の復元](../../crates/mon-storage/src/storage/backup/deleted_audio_publication_tests.rs)） |
| 保存先の再配置 | 保守状態でDB像と管理ファイル目録を作成します。Bootstrapの移動記録、配置先の所有台帳、コピー、型別履歴を保存して検証します。旧 `Storage` を不可逆に書込停止してから、起動設定を原子的に切り替えます。DB像・配置先台帳・起動設定はそれぞれ確定点を持ちます。 | `native_image_preserves_wal_ids_all_tables_settings_and_unregistered_audio`（[DB像](../../crates/mon-storage/src/storage/backup/relocation/tests.rs)）、`activation_publication_failure_before_or_after_rename_never_releases_old_writes`（[保存先切替](../../crates/mon-startup/src/bootstrap/placement/activation/tests.rs)） |
| 救済復元 | 新しい私有DBと管理ファイルを作り、検証と同期保存を終えてから起動設定を切り替えます。中断後は操作IDと確定済みの証拠を照合し、切替済みなら同じ結果を返します。 | `interruption_on_each_side_of_cutover_reuses_the_plan_and_preserves_the_original`（[救済復元](../../crates/mon-startup/src/bootstrap/salvage.rs)） |

## 理由

受付時の固定入力とジョブ、結果と成功状態、削除同意と対象記録は、片方だけが残ると再試行や回復の判断が変わります。会議DBの接続を共有すると、これらの操作は呼出側でまとめて確定でき、通知も同一の読取りスナップショットを使えます。SQLiteのauthorizerは接続に属するため、特権操作の終了と保護の復帰を接続mutex内に収めます。別の確定点を持つファイルや起動設定には、再起動後も照合できる所有記録を使います。

## 影響

最初の変更は本記録と回帰テストです。マージ後の設計確認では、`JobStore` のジョブIDに固定した読取り・状態操作・チェックポイント・一時進捗から検討します。続いて `MeetingDb` の会議・本文、音声・成果物へのアクセス、再生・特徴量キャッシュを扱い、各機能の結果確定と後続処理では横断トランザクションを保ちます。その後、接続に結び付く `DeletionFence`、バックアップ・追加復元の準備領域と台帳、Bootstrapの再配置・救済・起動設定切替を順に検討します。

[mon-processing の `JobContext`](../../crates/mon-processing/src/job_context.rs) は、ジョブに固定された入力、成果物、再開位置、進捗を扱い、各機能の結果を既存の保存処理で確定します。話者の特徴抽出と常駐ワーカーも同じコンテキストから開始します。[処理完了の判定](../../crates/mon-processing/src/analysis_worker/runners.rs) は成功結果と再読込したジョブを照合し、通知の結果は `NotificationCheck` で照合します。[Desktop の接続](../../app/src-tauri/src/analysis_worker/job_context.rs) は停止とジョブ進捗のコールバックを渡し、Tauriイベントを送出します。

## 参照元

- [保存資産の所有と復旧](0003-storage-recovery.md)
- [保存とバックアップと復旧の現行仕様](../spec/storage.md)
- [Issue #137](https://github.com/s-kodani/minuteson/issues/137)
- [PR #178の分割候補とJobContext](https://github.com/s-kodani/minuteson/pull/178)
