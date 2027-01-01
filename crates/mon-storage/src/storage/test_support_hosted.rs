//! Integration tests call these after installing the real admission.
#![allow(dead_code)]
pub mod storage_integration_tests_retained_backup_deleted_audio_tests {
    #[cfg(any(unix, windows))]
    pub fn deleted_audio_current_documents_roundtrip_three_times_with_available_neighbor_and_replay(
    ) {
        crate::storage::backup::archive::deleted_audio_tests::deleted_audio_current_documents_roundtrip_three_times_with_available_neighbor_and_replay();
    }
    #[cfg(any(unix, windows))]
    pub fn deleted_audio_export_cancellation_does_not_publish_or_mutate_source_history() {
        crate::storage::backup::archive::deleted_audio_tests::deleted_audio_export_cancellation_does_not_publish_or_mutate_source_history();
    }
    #[cfg(any(unix, windows))]
    pub fn deleted_audio_native_state_revival_stops_export_without_reclassifying_missing_source() {
        crate::storage::backup::archive::deleted_audio_tests::deleted_audio_native_state_revival_stops_export_without_reclassifying_missing_source();
    }
    #[cfg(any(unix, windows))]
    pub fn deleted_audio_reappeared_body_link_or_parent_is_never_silently_omitted() {
        crate::storage::backup::archive::deleted_audio_tests::deleted_audio_reappeared_body_link_or_parent_is_never_silently_omitted();
    }
    #[cfg(any(unix, windows))]
    pub fn deleted_audio_rehashed_manifest_cannot_change_reason_scope_version_or_fingerprints() {
        crate::storage::backup::archive::deleted_audio_tests::deleted_audio_rehashed_manifest_cannot_change_reason_scope_version_or_fingerprints();
    }
    #[cfg(any(unix, windows))]
    pub fn deleted_audio_snapshot_rechecks_absence_before_archive_bytes_are_written() {
        crate::storage::backup::archive::deleted_audio_tests::deleted_audio_snapshot_rechecks_absence_before_archive_bytes_are_written();
    }
    #[cfg(any(unix, windows))]
    pub fn deleted_audio_publication_commit_failure_rolls_back_unavailable_marker_and_preserves_reservation_for_retry(
    ) {
        crate::storage::backup::archive::deleted_audio_tests::publication_tests::deleted_audio_publication_commit_failure_rolls_back_unavailable_marker_and_preserves_reservation_for_retry();
    }
}
pub mod storage_integration_tests_retained_deletion_audio_completion_tests {
    #[cfg(any(unix, windows))]
    pub fn audio_completion_crash_child() {
        crate::storage::deletion::audio::intent::removal::completion::tests::audio_completion_crash_child();
    }
    pub fn audio_deletion_availability_survives_reopen_and_is_independent_of_meeting_deletion() {
        crate::storage::deletion::audio::intent::removal::completion::tests::audio_deletion_availability_survives_reopen_and_is_independent_of_meeting_deletion();
    }
    pub fn availability_validation_is_independent_of_other_meeting_running_jobs() {
        crate::storage::deletion::audio::intent::removal::completion::tests::availability_validation_is_independent_of_other_meeting_running_jobs();
    }
    pub fn cold_pending_completion_preserves_scoped_access_and_typed_audio_receipt_on_reopen() {
        crate::storage::deletion::audio::intent::removal::completion::tests::cold_pending_completion_preserves_scoped_access_and_typed_audio_receipt_on_reopen();
    }
    pub fn completed_metadata_corruption_and_ready_resurrection_never_grant_audio_access() {
        crate::storage::deletion::audio::intent::removal::completion::tests::completed_metadata_corruption_and_ready_resurrection_never_grant_audio_access();
    }
    pub fn completed_parent_replacement_or_symlink_is_attention_not_auto_cleanup() {
        crate::storage::deletion::audio::intent::removal::completion::tests::completed_parent_replacement_or_symlink_is_attention_not_auto_cleanup();
    }
    pub fn completed_startup_reappearance_never_deletes_or_recovers_stale_jobs() {
        crate::storage::deletion::audio::intent::removal::completion::tests::completed_startup_reappearance_never_deletes_or_recovers_stale_jobs();
    }
    pub fn completion_allows_later_text_edits_generation_and_nonaudio_assets_without_new_audio() {
        crate::storage::deletion::audio::intent::removal::completion::tests::completion_allows_later_text_edits_generation_and_nonaudio_assets_without_new_audio();
    }
    pub fn completion_changes_only_availability_retains_every_history_and_releases_hot_fence() {
        crate::storage::deletion::audio::intent::removal::completion::tests::completion_changes_only_availability_retains_every_history_and_releases_hot_fence();
    }
    #[cfg(any(unix, windows))]
    pub fn completion_sigkill_each_atomic_boundary_is_cleanup_or_fully_completed() {
        crate::storage::deletion::audio::intent::removal::completion::tests::completion_sigkill_each_atomic_boundary_is_cleanup_or_fully_completed();
    }
    pub fn current_completed_audio_reopens_preserving_unavailable_source_and_original_evidence() {
        crate::storage::deletion::audio::intent::removal::completion::tests::current_completed_audio_reopens_preserving_unavailable_source_and_original_evidence();
    }
    pub fn deleted_or_corrupt_audio_job_stays_queued_without_starving_other_meetings() {
        crate::storage::deletion::audio::intent::removal::completion::tests::deleted_or_corrupt_audio_job_stays_queued_without_starving_other_meetings();
    }
    pub fn diarization_enqueue_and_cached_input_reject_before_configuring_or_reading_snapshot() {
        crate::storage::deletion::audio::intent::removal::completion::tests::diarization_enqueue_and_cached_input_reject_before_configuring_or_reading_snapshot();
    }
    pub fn each_precommit_cancel_rolls_back_all_availability_and_progress_not_deleted_files() {
        crate::storage::deletion::audio::intent::removal::completion::tests::each_precommit_cancel_rolls_back_all_availability_and_progress_not_deleted_files();
    }
    pub fn failed_audio_retry_refuses_even_fixed_cached_input_and_preserves_original() {
        crate::storage::deletion::audio::intent::removal::completion::tests::failed_audio_retry_refuses_even_fixed_cached_input_and_preserves_original();
    }
    pub fn last_boundary_rechecks_retained_text_and_rolls_back_if_changed() {
        crate::storage::deletion::audio::intent::removal::completion::tests::last_boundary_rechecks_retained_text_and_rolls_back_if_changed();
    }
    pub fn late_cancel_cannot_turn_durable_completion_into_failure() {
        crate::storage::deletion::audio::intent::removal::completion::tests::late_cancel_cannot_turn_durable_completion_into_failure();
    }
    pub fn mime_case_cannot_retain_audio_body_or_bypass_deleted_source_admission() {
        crate::storage::deletion::audio::intent::removal::completion::tests::mime_case_cannot_retain_audio_body_or_bypass_deleted_source_admission();
    }
    pub fn native_raw_audio_deletion_cold_restart_removes_pcm_but_keeps_documents_and_raw_proofs() {
        crate::storage::deletion::audio::intent::removal::completion::tests::native_raw_audio_deletion_cold_restart_removes_pcm_but_keeps_documents_and_raw_proofs();
    }
    pub fn old_queued_audio_job_cannot_acquire_but_fixed_input_stays_readable() {
        crate::storage::deletion::audio::intent::removal::completion::tests::old_queued_audio_job_cannot_acquire_but_fixed_input_stays_readable();
    }
    pub fn paused_or_interrupted_audio_job_cannot_resume_without_mutating_its_history() {
        crate::storage::deletion::audio::intent::removal::completion::tests::paused_or_interrupted_audio_job_cannot_resume_without_mutating_its_history();
    }
    pub fn playback_and_new_audio_plans_reject_before_using_history_or_reappeared_body() {
        crate::storage::deletion::audio::intent::removal::completion::tests::playback_and_new_audio_plans_reject_before_using_history_or_reappeared_body();
    }
    pub fn postcommit_panic_keeps_receipt_and_restores_fence_before_callback() {
        crate::storage::deletion::audio::intent::removal::completion::tests::postcommit_panic_keeps_receipt_and_restores_fence_before_callback();
    }
    pub fn retained_transcript_draft_can_save_after_completion_without_changing_audio_history() {
        crate::storage::deletion::audio::intent::removal::completion::tests::retained_transcript_draft_can_save_after_completion_without_changing_audio_history();
    }
}
pub mod storage_integration_tests_retained_deletion_audio_intent_tests {
    #[cfg(any(unix, windows))]
    pub fn audio_consent_and_keep_sigkill_boundaries_preserve_atomic_receipts_and_original_audio() {
        crate::storage::deletion::audio::intent::tests::audio_consent_and_keep_sigkill_boundaries_preserve_atomic_receipts_and_original_audio();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_cancellation_before_header_mid_proofs_and_before_commit_rolls_back_all_rows(
    ) {
        crate::storage::deletion::audio::intent::tests::audio_consent_cancellation_before_header_mid_proofs_and_before_commit_rolls_back_all_rows();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_cold_keep_recovers_stale_audio_jobs_after_scoped_hold_is_released() {
        crate::storage::deletion::audio::intent::tests::audio_consent_cold_keep_recovers_stale_audio_jobs_after_scoped_hold_is_released();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_commit_wins_late_cancel_and_panic_keeps_durable_fence() {
        crate::storage::deletion::audio::intent::tests::audio_consent_commit_wins_late_cancel_and_panic_keeps_durable_fence();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_corrupt_subtype_proofs_progress_and_null_meeting_never_grant_keep() {
        crate::storage::deletion::audio::intent::tests::audio_consent_corrupt_subtype_proofs_progress_and_null_meeting_never_grant_keep();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_crash_child() {
        crate::storage::deletion::audio::intent::tests::audio_consent_crash_child();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_detects_scope_mutation_at_final_commit_boundary_without_adopting_it() {
        crate::storage::deletion::audio::intent::tests::audio_consent_detects_scope_mutation_at_final_commit_boundary_without_adopting_it();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_does_not_clear_other_pending_intents_or_use_replaced_storage() {
        crate::storage::deletion::audio::intent::tests::audio_consent_does_not_clear_other_pending_intents_or_use_replaced_storage();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_is_atomic_typed_and_preserves_all_documents_audio_and_original_review_hash(
    ) {
        crate::storage::deletion::audio::intent::tests::audio_consent_is_atomic_typed_and_preserves_all_documents_audio_and_original_review_hash();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_keep_cancel_and_panic_roll_back_progress_and_restore_writer_protection() {
        crate::storage::deletion::audio::intent::tests::audio_consent_keep_cancel_and_panic_roll_back_progress_and_restore_writer_protection();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_keep_commit_wins_late_cancel_without_claiming_audio_was_restored() {
        crate::storage::deletion::audio::intent::tests::audio_consent_keep_commit_wins_late_cancel_without_claiming_audio_was_restored();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_keep_is_idempotent_preserves_changed_missing_and_new_files_without_reviving(
    ) {
        crate::storage::deletion::audio::intent::tests::audio_consent_keep_is_idempotent_preserves_changed_missing_and_new_files_without_reviving();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_preserves_unicode_paths_missing_audio_and_non_audio_registration() {
        crate::storage::deletion::audio::intent::tests::audio_consent_preserves_unicode_paths_missing_audio_and_non_audio_registration();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_rejects_disabled_reference_guards_and_unknown_schema_without_changes() {
        crate::storage::deletion::audio::intent::tests::audio_consent_rejects_disabled_reference_guards_and_unknown_schema_without_changes();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_rejects_stale_audio_and_retained_document_before_any_durable_write() {
        crate::storage::deletion::audio::intent::tests::audio_consent_rejects_stale_audio_and_retained_document_before_any_durable_write();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_replay_preserves_consent_and_rejects_changed_policy_scope_or_other_operation(
    ) {
        crate::storage::deletion::audio::intent::tests::audio_consent_replay_preserves_consent_and_rejects_changed_policy_scope_or_other_operation();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_requires_active_real_lease_for_save_verify_keep_and_cold_admission() {
        crate::storage::deletion::audio::intent::tests::audio_consent_requires_active_real_lease_for_save_verify_keep_and_cold_admission();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_consent_requires_distinct_unregistered_audio_and_unclassified_retention_choices() {
        crate::storage::deletion::audio::intent::tests::audio_consent_requires_distinct_unregistered_audio_and_unclassified_retention_choices();
    }
    #[cfg(any(unix, windows))]
    pub fn native_raw_audio_requires_distinct_unregistered_consent_and_blocks_changed_review() {
        crate::storage::deletion::audio::intent::tests::native_raw_audio_requires_distinct_unregistered_consent_and_blocks_changed_review();
    }
}
pub mod storage_integration_tests_retained_deletion_audio_reconfirmation_tests {
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_changed_original_seal_and_unowned_database_copy_do_not_authorize_review(
    ) {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_changed_original_seal_and_unowned_database_copy_do_not_authorize_review();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_cold_preserves_stale_jobs_until_normal_recovery_after_reopen() {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_cold_preserves_stale_jobs_until_normal_recovery_after_reopen();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_cold_resolves_attention_and_preserves_restart_barrier() {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_cold_resolves_attention_and_preserves_restart_barrier();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_crash_child() {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_crash_child();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_current_inventory_changes_cancel_or_dead_lease_never_publish_consent(
    ) {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_current_inventory_changes_cancel_or_dead_lease_never_publish_consent();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_each_precommit_cancel_rolls_back_new_operation_and_original() {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_each_precommit_cancel_rolls_back_new_operation_and_original();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_exact_historical_reservations_need_explicit_unregistered_choice() {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_exact_historical_reservations_need_explicit_unregistered_choice();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_keep_unstarted_leaves_old_attention_and_can_review_again() {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_keep_unstarted_leaves_old_attention_and_can_review_again();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_keeps_original_availability_documents_and_postcompletion_edits() {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_keeps_original_availability_documents_and_postcompletion_edits();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_multiple_generations_derive_prior_reserved_names_without_recursive_loading(
    ) {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_multiple_generations_derive_prior_reserved_names_without_recursive_loading();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_real_sigkill_after_consent_commit_cold_resumes_fixed_plan() {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_real_sigkill_after_consent_commit_cold_resumes_fixed_plan();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_rejects_clock_rollback_before_publishing_new_consent() {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_rejects_clock_rollback_before_publishing_new_consent();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_reconfirmation_saved_policy_replays_and_conflicting_operation_id_is_rejected() {
        crate::storage::deletion::audio::intent::reconfirmation::tests::audio_reconfirmation_saved_policy_replays_and_conflicting_operation_id_is_rejected();
    }
}
pub mod storage_integration_tests_retained_deletion_audio_removal_tests {
    #[cfg(any(unix, windows))]
    pub fn audio_removal_cancel_at_each_boundary_resumes_same_receipt_without_deleting_retained_files(
    ) {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_cancel_at_each_boundary_resumes_same_receipt_without_deleting_retained_files();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_cancelled_shared_owner_cannot_run_even_if_callback_never_cancels() {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_cancelled_shared_owner_cannot_run_even_if_callback_never_cancels();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_changed_database_text_and_independent_pending_receipt_stop_before_audio_changes(
    ) {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_changed_database_text_and_independent_pending_receipt_stop_before_audio_changes();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_corrupt_progress_cursor_subtype_and_held_record_never_grant_a_writer() {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_corrupt_progress_cursor_subtype_and_held_record_never_grant_a_writer();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_crash_child() {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_crash_child();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_does_not_adopt_reappeared_missing_or_processed_audio_after_files_removed()
    {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_does_not_adopt_reappeared_missing_or_processed_audio_after_files_removed();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_leaf_links_parent_substitution_and_root_substitution_keep_external_data() {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_leaf_links_parent_substitution_and_root_substitution_keep_external_data();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_missing_registered_audio_is_not_recreated_or_double_counted() {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_missing_registered_audio_is_not_recreated_or_double_counted();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_new_hardlink_is_not_unlinked_or_followed() {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_new_hardlink_is_not_unlinked_or_followed();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_preserves_all_text_rows_manifests_directories_external_and_neighbor_files()
    {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_preserves_all_text_rows_manifests_directories_external_and_neighbor_files();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_rejects_changes_to_retained_files_at_both_irreversible_boundaries() {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_rejects_changes_to_retained_files_at_both_irreversible_boundaries();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_rejects_new_unknown_file_and_missing_retained_file_after_partial_stop() {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_rejects_new_unknown_file_and_missing_retained_file_after_partial_stop();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_reservation_collision_is_never_adopted_even_if_included_in_original_review(
    ) {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_reservation_collision_is_never_adopted_even_if_included_in_original_review();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_same_parent_many_registered_files_has_exact_progress_and_keeps_unknowns() {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_same_parent_many_registered_files_has_exact_progress_and_keeps_unknowns();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_sigkill_preserves_exact_reserved_audio_and_resumes_every_persisted_boundary(
    ) {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_sigkill_preserves_exact_reserved_audio_and_resumes_every_persisted_boundary();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_staged_change_original_reappearance_and_missing_unstaged_audio_are_refused(
    ) {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_staged_change_original_reappearance_and_missing_unstaged_audio_are_refused();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_removal_start_requires_unchanged_consent_real_lease_and_is_never_reconsent() {
        crate::storage::deletion::audio::intent::removal::tests::audio_removal_start_requires_unchanged_consent_real_lease_and_is_never_reconsent();
    }
    #[cfg(unix)]
    pub fn flac_workspace_audio_removal_reopens_after_rename_unlink_and_advance_with_fixed_metadata(
    ) {
        crate::storage::deletion::audio::intent::removal::tests::flac_workspace_audio_removal_reopens_after_rename_unlink_and_advance_with_fixed_metadata();
    }
}
pub mod storage_integration_tests_retained_deletion_audio_renewal_tests {
    #[cfg(any(unix, windows))]
    pub fn ancestral_remaining_history_survives_actual_full_meeting_purge_without_live_permission()
    {
        crate::storage::deletion::audio::intent::removal::renewal::tests::ancestral_remaining_history_survives_actual_full_meeting_purge_without_live_permission();
    }
    #[cfg(any(unix, windows))]
    pub fn ancestral_unobserved_reservation_requires_new_choice_and_cold_resumes_exact_scope() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::ancestral_unobserved_reservation_requires_new_choice_and_cold_resumes_exact_scope();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_renewal_crash_child() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::audio_renewal_crash_child(
        );
    }
    #[cfg(any(unix, windows))]
    pub fn cancellation_at_each_transaction_boundary_rolls_back_audit_and_cursor() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::cancellation_at_each_transaction_boundary_rolls_back_audit_and_cursor();
    }
    #[cfg(any(unix, windows))]
    pub fn canonical_oversized_chain_is_rejected_before_reading_its_snapshot_chunks() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::canonical_oversized_chain_is_rejected_before_reading_its_snapshot_chunks();
    }
    #[cfg(any(unix, windows))]
    pub fn changed_remaining_requires_new_consent_preserves_original_and_exact_retry() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::changed_remaining_requires_new_consent_preserves_original_and_exact_retry();
    }
    #[cfg(any(unix, windows))]
    pub fn cleanup_reappearance_can_be_reviewed_before_availability_commit() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::cleanup_reappearance_can_be_reviewed_before_availability_commit();
    }
    #[cfg(any(unix, windows))]
    pub fn clock_rollback_and_new_reservation_collision_do_not_publish_audit() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::clock_rollback_and_new_reservation_collision_do_not_publish_audit();
    }
    #[cfg(any(unix, windows))]
    pub fn committed_consent_wins_late_cancellation_but_cold_resume_requires_saved_policy() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::committed_consent_wins_late_cancellation_but_cold_resume_requires_saved_policy();
    }
    #[cfg(any(unix, windows))]
    pub fn corrupted_audit_and_orphan_audit_cannot_unfence_startup() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::corrupted_audit_and_orphan_audit_cannot_unfence_startup();
    }
    #[cfg(any(unix, windows))]
    pub fn forged_canonical_ancestral_membership_never_becomes_a_receipt_or_deletion_permit() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::forged_canonical_ancestral_membership_never_becomes_a_receipt_or_deletion_permit();
    }
    #[cfg(any(unix, windows))]
    pub fn grandparent_paths_survive_multiple_completed_sources_and_repeated_remaining_reviews() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::grandparent_paths_survive_multiple_completed_sources_and_repeated_remaining_reviews();
    }
    #[cfg(any(unix, windows))]
    pub fn long_audio_ancestral_remaining_history_survives_full_meeting_purge_without_live_permission(
    ) {
        crate::storage::deletion::audio::intent::removal::renewal::tests::long_audio_ancestral_remaining_history_survives_full_meeting_purge_without_live_permission();
    }
    #[cfg(any(unix, windows))]
    pub fn long_audio_changed_staged_path_requires_new_choice_and_keeps_previous_pending_proof() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::long_audio_changed_staged_path_requires_new_choice_and_keeps_previous_pending_proof();
    }
    #[cfg(any(unix, windows))]
    pub fn long_audio_completed_and_ancestral_reservations_need_distinct_and_remaining_consents() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::long_audio_completed_and_ancestral_reservations_need_distinct_and_remaining_consents();
    }
    #[cfg(any(unix, windows))]
    pub fn long_audio_forged_canonical_reserved_membership_is_not_a_typed_receipt() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::long_audio_forged_canonical_reserved_membership_is_not_a_typed_receipt();
    }
    #[cfg(any(unix, windows))]
    pub fn long_audio_lookalike_links_and_directories_never_become_observation_or_removal_permission(
    ) {
        crate::storage::deletion::audio::intent::removal::renewal::tests::long_audio_lookalike_links_and_directories_never_become_observation_or_removal_permission();
    }
    #[cfg(any(unix, windows))]
    pub fn long_audio_unchanged_reserved_rename_cold_resumes_without_another_consent() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::long_audio_unchanged_reserved_rename_cold_resumes_without_another_consent();
    }
    #[cfg(any(unix, windows))]
    pub fn new_unregistered_audio_and_stale_review_never_borrow_old_consent() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::new_unregistered_audio_and_stale_review_never_borrow_old_consent();
    }
    #[cfg(any(unix, windows))]
    pub fn old_remaining_record_is_rejected_without_removing_current_audio() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::old_remaining_record_is_rejected_without_removing_current_audio();
    }
    #[cfg(any(unix, windows))]
    pub fn real_lease_and_unchanged_database_metadata_are_required() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::real_lease_and_unchanged_database_metadata_are_required();
    }
    #[cfg(any(unix, windows))]
    pub fn real_sigkill_before_and_after_commit_cold_reads_only_the_committed_generation() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::real_sigkill_before_and_after_commit_cold_reads_only_the_committed_generation();
    }
    #[cfg(any(unix, windows))]
    pub fn renewed_audit_remains_valid_after_whole_meeting_fk_detachment() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::renewed_audit_remains_valid_after_whole_meeting_fk_detachment();
    }
    #[cfg(any(unix, windows))]
    pub fn renewed_completion_is_a_typed_source_for_a_new_distinct_audio_operation() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::renewed_completion_is_a_typed_source_for_a_new_distinct_audio_operation();
    }
    #[cfg(any(unix, windows))]
    pub fn staged_reservation_is_exact_history_and_old_pending_proof_is_preserved() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::staged_reservation_is_exact_history_and_old_pending_proof_is_preserved();
    }
    #[cfg(any(unix, windows))]
    pub fn symlink_and_hardlink_are_not_adopted_into_a_new_plan() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::symlink_and_hardlink_are_not_adopted_into_a_new_plan();
    }
    #[cfg(any(unix, windows))]
    pub fn thirty_two_real_generations_are_valid_and_the_next_review_is_not_admitted() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::thirty_two_real_generations_are_valid_and_the_next_review_is_not_admitted();
    }
    #[cfg(any(unix, windows))]
    pub fn two_reconfirmations_keep_processed_cursor_and_all_historical_reservations() {
        crate::storage::deletion::audio::intent::removal::renewal::tests::two_reconfirmations_keep_processed_cursor_and_all_historical_reservations();
    }
}
pub mod storage_integration_tests_retained_deletion_audio_supersession_tests {
    #[cfg(any(unix, windows))]
    pub fn audio_supersession_actual_shared_controller_deletes_rows_without_rewriting_audio_consent_and_restart_is_writable(
    ) {
        crate::storage::deletion::audio_supersession::tests::audio_supersession_actual_shared_controller_deletes_rows_without_rewriting_audio_consent_and_restart_is_writable();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_supersession_cancel_before_row_commit_rolls_back_marker_rows_and_fk_together_then_retries(
    ) {
        crate::storage::deletion::audio_supersession::tests::audio_supersession_cancel_before_row_commit_rolls_back_marker_rows_and_fk_together_then_retries();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_supersession_committed_rows_survive_cold_restart_before_purge_without_spurious_audio_attention(
    ) {
        crate::storage::deletion::audio_supersession::tests::audio_supersession_committed_rows_survive_cold_restart_before_purge_without_spurious_audio_attention();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_supersession_missing_marker_does_not_weaken_normal_detached_fk_rejection() {
        crate::storage::deletion::audio_supersession::tests::audio_supersession_missing_marker_does_not_weaken_normal_detached_fk_rejection();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_supersession_orphan_duplicate_or_path_bearing_markers_fail_closed() {
        crate::storage::deletion::audio_supersession::tests::audio_supersession_orphan_duplicate_or_path_bearing_markers_fail_closed();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_supersession_parent_reconfirmation_resolves_reappearance_without_new_audio_consent_or_rewritten_history(
    ) {
        crate::storage::deletion::audio_supersession::tests::audio_supersession_parent_reconfirmation_resolves_reappearance_without_new_audio_consent_or_rewritten_history();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_supersession_preserved_native_metadata_or_chunk_changes_block_backup_and_startup()
    {
        crate::storage::deletion::audio_supersession::tests::audio_supersession_preserved_native_metadata_or_chunk_changes_block_backup_and_startup();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_supersession_recreated_db_or_logical_or_reserved_root_is_retained_and_never_reclassified(
    ) {
        crate::storage::deletion::audio_supersession::tests::audio_supersession_recreated_db_or_logical_or_reserved_root_is_retained_and_never_reclassified();
    }
    #[cfg(any(unix, windows))]
    pub fn audio_supersession_rehashed_scope_membership_order_and_identity_changes_never_admit_detached_history(
    ) {
        crate::storage::deletion::audio_supersession::tests::audio_supersession_rehashed_scope_membership_order_and_identity_changes_never_admit_detached_history();
    }
}
pub mod storage_integration_tests_retained_deletion_audio_tests {
    pub fn audio_only_deletion_keeps_documents_and_originals_after_reopen() {
        crate::storage::deletion::audio::tests::audio_only_deletion_keeps_documents_and_originals_after_reopen();
    }
}
pub mod storage_integration_tests_retained_deletion_database_renewal_tests {
    #[cfg(any(unix, windows))]
    pub fn database_renewal_after_cold_completion_retains_actual_restart_fenced_admission_for_new_pending_plan(
    ) {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_after_cold_completion_retains_actual_restart_fenced_admission_for_new_pending_plan();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_all_three_stages_preserve_original_evidence_and_resume_without_row_recreation(
    ) {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_all_three_stages_preserve_original_evidence_and_resume_without_row_recreation();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_cancellation_rolls_back_audit_and_plan_at_all_precommit_boundaries() {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_cancellation_rolls_back_audit_and_plan_at_all_precommit_boundaries();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_chained_reviews_preserve_monotonic_row_and_purge_stages() {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_chained_reviews_preserve_monotonic_row_and_purge_stages();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_committed_cancel_cold_reopen_retains_stage_and_scoped_or_history_fence()
    {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_committed_cancel_cold_reopen_retains_stage_and_scoped_or_history_fence();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_native_cancel_after_publication_reloads_fixed_stage_and_does_not_reconsent_on_retry(
    ) {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_native_cancel_after_publication_reloads_fixed_stage_and_does_not_reconsent_on_retry();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_native_preview_requires_new_id_and_unknown_decision_then_finishes_each_db_stage(
    ) {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_native_preview_requires_new_id_and_unknown_decision_then_finishes_each_db_stage();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_refuses_changed_review_and_cancelled_actual_lease_without_new_audit() {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_refuses_changed_review_and_cancelled_actual_lease_without_new_audit();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_rejects_downgraded_or_forgotten_phase_and_does_not_revert_completed_sql_state(
    ) {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_rejects_downgraded_or_forgotten_phase_and_does_not_revert_completed_sql_state();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_reserved_sibling_and_coexisting_tree_require_new_consent_in_all_sql_stages(
    ) {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_reserved_sibling_and_coexisting_tree_require_new_consent_in_all_sql_stages();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_residual_file_boundaries_cold_resume_preserve_staging_and_completed_sql_state(
    ) {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_residual_file_boundaries_cold_resume_preserve_staging_and_completed_sql_state();
    }
    #[cfg(any(unix, windows))]
    pub fn database_renewal_retains_old_generation_root_reservation_created_after_plan_switch() {
        crate::storage::deletion::completion::tests::database_renewal_tests::database_renewal_retains_old_generation_root_reservation_created_after_plan_switch();
    }
}
pub mod storage_integration_tests_retained_deletion_kept_audio_supersession_crash_tests {
    #[cfg(any(unix, windows))]
    pub fn kept_audio_supersession_checkpoint_child() {
        crate::storage::deletion::audio_supersession::tests::kept_history::crash::kept_audio_supersession_checkpoint_child();
    }
    #[cfg(any(unix, windows))]
    pub fn kept_audio_supersession_sigkill_on_both_sides_of_rows_commit_preserves_consent_and_resumes(
    ) {
        crate::storage::deletion::audio_supersession::tests::kept_history::crash::kept_audio_supersession_sigkill_on_both_sides_of_rows_commit_preserves_consent_and_resumes();
    }
}
pub mod storage_integration_tests_retained_deletion_kept_audio_supersession_tests {
    #[cfg(any(unix, windows))]
    pub fn kept_audio_supersession_cancel_rolls_back_marker_and_fks_then_cold_purge_resumes() {
        crate::storage::deletion::audio_supersession::tests::kept_history::kept_audio_supersession_cancel_rolls_back_marker_and_fks_then_cold_purge_resumes();
    }
    #[cfg(any(unix, windows))]
    pub fn kept_audio_supersession_kept_only_is_v2_and_never_becomes_completed_or_executable() {
        crate::storage::deletion::audio_supersession::tests::kept_history::kept_audio_supersession_kept_only_is_v2_and_never_becomes_completed_or_executable();
    }
    #[cfg(any(unix, windows))]
    pub fn kept_audio_supersession_kept_v2_child_preserves_completed_ancestor_and_all_evidence() {
        crate::storage::deletion::audio_supersession::tests::kept_history::kept_audio_supersession_kept_v2_child_preserves_completed_ancestor_and_all_evidence();
    }
    #[cfg(any(unix, windows))]
    pub fn kept_audio_supersession_missing_duplicate_or_mutated_history_blocks_startup_without_repair(
    ) {
        crate::storage::deletion::audio_supersession::tests::kept_history::kept_audio_supersession_missing_duplicate_or_mutated_history_blocks_startup_without_repair();
    }
    #[cfg(any(unix, windows))]
    pub fn kept_audio_supersession_rehashed_version_membership_overlap_and_boundaries_fail_closed()
    {
        crate::storage::deletion::audio_supersession::tests::kept_history::kept_audio_supersession_rehashed_version_membership_overlap_and_boundaries_fail_closed();
    }
}
pub mod storage_integration_tests_retained_deletion_kept_meeting_supersession_crash_tests {
    #[cfg(any(unix, windows))]
    pub fn kept_meeting_supersession_checkpoint_child() {
        crate::storage::deletion::audio_supersession::tests::kept_meeting::crash::kept_meeting_supersession_checkpoint_child();
    }
    #[cfg(any(unix, windows))]
    pub fn kept_meeting_supersession_sigkill_before_and_after_rows_commit_preserves_original_and_resumes(
    ) {
        crate::storage::deletion::audio_supersession::tests::kept_meeting::crash::kept_meeting_supersession_sigkill_before_and_after_rows_commit_preserves_original_and_resumes();
    }
}
pub mod storage_integration_tests_retained_deletion_kept_meeting_supersession_tests {
    #[cfg(any(unix, windows))]
    pub fn kept_meeting_supersession_cancel_rolls_back_then_cold_rows_committed_purge_resumes() {
        crate::storage::deletion::audio_supersession::tests::kept_meeting::kept_meeting_supersession_cancel_rolls_back_then_cold_rows_committed_purge_resumes();
    }
    #[cfg(any(unix, windows))]
    pub fn kept_meeting_supersession_mixed_completed_and_kept_audio_sets_remain_separate() {
        crate::storage::deletion::audio_supersession::tests::kept_meeting::kept_meeting_supersession_mixed_completed_and_kept_audio_sets_remain_separate();
    }
    #[cfg(any(unix, windows))]
    pub fn kept_meeting_supersession_only_kept_meeting_is_v3_and_cannot_resume_old_consent() {
        crate::storage::deletion::audio_supersession::tests::kept_meeting::kept_meeting_supersession_only_kept_meeting_is_v3_and_cannot_resume_old_consent();
    }
    #[cfg(any(unix, windows))]
    pub fn kept_meeting_supersession_orphan_duplicate_and_mutated_evidence_are_fenced_without_repair(
    ) {
        crate::storage::deletion::audio_supersession::tests::kept_meeting::kept_meeting_supersession_orphan_duplicate_and_mutated_evidence_are_fenced_without_repair();
    }
    #[cfg(any(unix, windows))]
    pub fn kept_meeting_supersession_rehashed_version_sets_overlap_and_limits_fail_closed() {
        crate::storage::deletion::audio_supersession::tests::kept_meeting::kept_meeting_supersession_rehashed_version_sets_overlap_and_limits_fail_closed();
    }
}
pub mod storage_integration_tests_retained_deletion_model_cleanup_tests {
    pub fn automatic_cleanup_journal_never_accepts_other_models_or_corrupt_saved_state() {
        crate::storage::deletion::models::cleanup::tests::automatic_cleanup_journal_never_accepts_other_models_or_corrupt_saved_state();
    }
    pub fn automatic_cleanup_rejects_changed_keeper_unknown_files_and_cancellation() {
        crate::storage::deletion::models::cleanup::tests::automatic_cleanup_rejects_changed_keeper_unknown_files_and_cancellation();
    }
    pub fn automatic_cleanup_removes_only_duplicate_body_keeps_history_and_does_not_fence_meetings()
    {
        crate::storage::deletion::models::cleanup::tests::automatic_cleanup_removes_only_duplicate_body_keeps_history_and_does_not_fence_meetings();
    }
    pub fn automatic_cleanup_resumes_after_journaled_rename_and_reopen() {
        crate::storage::deletion::models::cleanup::tests::automatic_cleanup_resumes_after_journaled_rename_and_reopen();
    }
    pub fn automatic_cleanup_sweep_retires_old_profile_body_after_success_without_changing_selection(
    ) {
        crate::storage::deletion::models::cleanup::tests::automatic_cleanup_sweep_retires_old_profile_body_after_success_without_changing_selection();
    }
    #[cfg(target_os = "macos")]
    pub fn folder_cleanup_reads_only_the_kept_package_and_records_three_boundaries() {
        crate::storage::deletion::models::cleanup::tests::folder_cleanup_reads_only_the_kept_package_and_records_three_boundaries();
    }
    pub fn folder_cleanup_reads_only_a_changed_kept_weight() {
        crate::storage::deletion::models::cleanup::tests::folder_cleanup_reads_only_a_changed_kept_weight();
    }
    pub fn folder_cleanup_keeps_the_duplicate_when_the_keeper_changes_midway() {
        crate::storage::deletion::models::cleanup::tests::folder_cleanup_keeps_the_duplicate_when_the_keeper_changes_midway();
    }
    pub fn folder_cleanup_resumes_original_job_and_preserves_unowned_changes() {
        crate::storage::deletion::models::cleanup::tests::folder_cleanup_resumes_original_job_and_preserves_unowned_changes();
    }
    pub fn retired_whisper_body_is_removed_without_a_replacement_and_its_record_stays() {
        crate::storage::deletion::models::cleanup::tests::retired_whisper_body_is_removed_without_a_replacement_and_its_record_stays();
    }
    pub fn retired_whisper_cleanup_resumes_and_preserves_unowned_changes() {
        crate::storage::deletion::models::cleanup::tests::retired_whisper_cleanup_resumes_and_preserves_unowned_changes();
    }
}
pub mod storage_integration_tests_retained_deletion_model_intent_tests {
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_absent_package_is_not_recreated_and_missing_root_is_rejected() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_absent_package_is_not_recreated_and_missing_root_is_rejected();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_cancellation_rolls_back_header_and_every_chunk() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_cancellation_rolls_back_header_and_every_chunk();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_cold_keep_requires_restart_before_deferred_recovery() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_cold_keep_requires_restart_before_deferred_recovery();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_corrupt_chunks_and_unknown_asset_records_remain_fenced() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_corrupt_chunks_and_unknown_asset_records_remain_fenced();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_is_atomic_readable_and_preserves_history_and_files() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_is_atomic_readable_and_preserves_history_and_files();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_keep_cancellation_restores_fence_and_preserves_receipt() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_keep_cancellation_restores_fence_and_preserves_receipt();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_keep_is_idempotent_preserves_changed_tree_and_never_revives() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_keep_is_idempotent_preserves_changed_tree_and_never_revives();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_keeps_long_unicode_paths_without_path_table_truncation() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_keeps_long_unicode_paths_without_path_table_truncation();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_rejects_disabled_reference_guards_and_unknown_schema() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_rejects_disabled_reference_guards_and_unknown_schema();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_rejects_running_sql_work_but_allows_stale_partial_package() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_rejects_running_sql_work_but_allows_stale_partial_package();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_rejects_stale_preview_and_requires_explicit_unknown_policy() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_rejects_stale_preview_and_requires_explicit_unknown_policy();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_requires_live_lease_even_with_valid_saved_evidence() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_requires_live_lease_even_with_valid_saved_evidence();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_resume_admission_checks_native_gates_and_exact_record() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_resume_admission_checks_native_gates_and_exact_record();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_retry_keeps_consent_time_and_rejects_changed_policy_or_scope() {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_retry_keeps_consent_time_and_rejects_changed_policy_or_scope();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_consent_root_replacement_or_installing_state_never_reuses_unstarted_permission(
    ) {
        crate::storage::deletion::models::tests::durable::model_deletion_consent_root_replacement_or_installing_state_never_reuses_unstarted_permission();
    }
}
pub mod storage_integration_tests_retained_deletion_model_removal_tests {
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_cancellation_and_cold_resume_at_every_journal_boundary() {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_cancellation_and_cold_resume_at_every_journal_boundary();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_cancelled_real_lease_rejects_resume_and_preserves_remaining() {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_cancelled_real_lease_rejects_resume_and_preserves_remaining();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_crash_child() {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_crash_child(
        );
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_process_sigkill_resumes_every_persisted_boundary_without_history_loss(
    ) {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_process_sigkill_resumes_every_persisted_boundary_without_history_loss();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_removes_only_fixed_package_and_preserves_cpu_profiles_jobs_settings()
    {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_removes_only_fixed_package_and_preserves_cpu_profiles_jobs_settings();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_missing_and_changed_registered_files_need_fixed_consent_not_recreation(
    ) {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_missing_and_changed_registered_files_need_fixed_consent_not_recreation();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_explicit_unknowns_are_removed_but_new_contents_are_never_adopted() {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_explicit_unknowns_are_removed_but_new_contents_are_never_adopted();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_changed_tree_at_irreversible_boundary_blocks_unlink() {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_changed_tree_at_irreversible_boundary_blocks_unlink();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_reserved_name_collision_and_links_are_retained() {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_reserved_name_collision_and_links_are_retained();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_completed_record_does_not_authorize_reappeared_contents() {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_completed_record_does_not_authorize_reappeared_contents();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_panic_releases_writer_without_releasing_persistent_fence() {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_panic_releases_writer_without_releasing_persistent_fence();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_corrupt_progress_is_not_deletion_or_availability_authority() {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_corrupt_progress_is_not_deletion_or_availability_authority();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_body_full_256_object_limit_does_not_double_count_staged_missing_originals(
    ) {
        crate::storage::deletion::models::tests::durable::removing::model_deletion_body_full_256_object_limit_does_not_double_count_staged_missing_originals();
    }
}
pub mod storage_integration_tests_retained_deletion_model_renewal_tests {
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_completed_cancel_and_cancelled_lease_do_not_leave_a_phantom_fence(
    ) {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_completed_cancel_and_cancelled_lease_do_not_leave_a_phantom_fence();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_completed_source_preserves_completed_state_and_requires_cold_restart(
    ) {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_completed_source_preserves_completed_state_and_requires_cold_restart();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_crash_child() {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_crash_child();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_multiple_generations_and_partial_resume_keep_previous_audits() {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_multiple_generations_and_partial_resume_keep_previous_audits();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_sigkill_at_audit_boundaries_is_atomic_and_preserves_original() {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_sigkill_at_audit_boundaries_is_atomic_and_preserves_original();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_sigkill_resumes_reserved_files_from_saved_new_scope() {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_sigkill_resumes_reserved_files_from_saved_new_scope();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_preserves_original_and_partial_history_requires_unknown_consent_and_replays(
    ) {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_preserves_original_and_partial_history_requires_unknown_consent_and_replays();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_exact_staged_root_and_reappeared_logical_root_never_enumerate_siblings(
    ) {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_exact_staged_root_and_reappeared_logical_root_never_enumerate_siblings();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_rejects_changes_after_review_and_retains_all_evidence() {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_rejects_changes_after_review_and_retains_all_evidence();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_cancel_rolls_back_all_audit_proofs_and_cursor_at_each_boundary() {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_cancel_rolls_back_all_audit_proofs_and_cursor_at_each_boundary();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_corrupt_chain_and_proof_are_never_adopted_or_executed() {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_corrupt_chain_and_proof_are_never_adopted_or_executed();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_links_root_replacement_and_reservation_collision_preserve_targets(
    ) {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_links_root_replacement_and_reservation_collision_preserve_targets();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_generation_bound_is_enforced_without_replacing_evidence() {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_generation_bound_is_enforced_without_replacing_evidence();
    }
    #[cfg(any(unix, windows))]
    pub fn model_deletion_renewal_rehashed_foreign_scope_is_not_a_deletion_authority() {
        crate::storage::deletion::models::tests::durable::removing::renewing::model_deletion_renewal_rehashed_foreign_scope_is_not_a_deletion_authority();
    }
}
pub mod storage_integration_tests_retained_deletion_model_startup_tests {
    #[cfg(any(unix, windows))]
    pub fn current_completed_model_reopens_without_rewriting_evidence_or_reviving_bodies() {
        crate::storage::deletion::models::startup::tests::current_completed_model_reopens_without_rewriting_evidence_or_reviving_bodies();
    }
    #[cfg(any(unix, windows))]
    pub fn history_model_consent_with_mismatched_schema_is_rejected_without_starting_deletion() {
        crate::storage::deletion::models::startup::tests::history_model_consent_with_mismatched_schema_is_rejected_without_starting_deletion();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_active_reconfirmation_chain_survives_cold_restart_and_rejects_orphan_marker(
    ) {
        crate::storage::deletion::models::startup::tests::model_startup_active_reconfirmation_chain_survives_cold_restart_and_rejects_orphan_marker();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_changed_completed_receipt_never_unlocks_or_rewrites_evidence() {
        crate::storage::deletion::models::startup::tests::model_startup_changed_completed_receipt_never_unlocks_or_rewrites_evidence();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_clean_completion_allows_ordinary_recovery_and_keeps_original() {
        crate::storage::deletion::models::startup::tests::model_startup_clean_completion_allows_ordinary_recovery_and_keeps_original();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_database_identity_replacement_defers_recovery_and_retains_receipt() {
        crate::storage::deletion::models::startup::tests::model_startup_database_identity_replacement_defers_recovery_and_retains_receipt();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_defers_stale_jobs_but_never_bypasses_actual_worker_admission() {
        crate::storage::deletion::models::startup::tests::model_startup_defers_stale_jobs_but_never_bypasses_actual_worker_admission();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_exact_reserved_root_is_reviewed_without_adopting_neighbors() {
        crate::storage::deletion::models::startup::tests::model_startup_exact_reserved_root_is_reviewed_without_adopting_neighbors();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_final_reappearance_or_cancel_preserves_hint_for_explicit_ack() {
        crate::storage::deletion::models::startup::tests::model_startup_final_reappearance_or_cancel_preserves_hint_for_explicit_ack();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_independent_completed_hints_do_not_unlock_each_other() {
        crate::storage::deletion::models::startup::tests::model_startup_independent_completed_hints_do_not_unlock_each_other();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_native_root_identity_replacement_is_not_adopted() {
        crate::storage::deletion::models::startup::tests::model_startup_native_root_identity_replacement_is_not_adopted();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_reappearance_is_memory_only_requires_new_consent_and_cold_restart() {
        crate::storage::deletion::models::startup::tests::model_startup_reappearance_is_memory_only_requires_new_consent_and_cold_restart();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_regular_file_and_link_are_retained_without_following() {
        crate::storage::deletion::models::startup::tests::model_startup_regular_file_and_link_are_retained_without_following();
    }
    #[cfg(any(unix, windows))]
    pub fn model_startup_wrong_native_root_never_inspects_saved_foreign_root() {
        crate::storage::deletion::models::startup::tests::model_startup_wrong_native_root_never_inspects_saved_foreign_root();
    }
}
pub mod storage_integration_tests_retained_deletion_operations_tests {
    #[cfg(any(unix, windows))]
    pub fn automatic_cleanup_cancels_unstarted_without_deleting_changed_audio() {
        crate::storage::deletion::operations::tests::automatic_cleanup_cancels_unstarted_without_deleting_changed_audio();
    }
    #[cfg(any(unix, windows))]
    pub fn automatic_cleanup_finishes_fixed_scope_and_preserves_reappeared_files() {
        crate::storage::deletion::operations::tests::automatic_cleanup_finishes_fixed_scope_and_preserves_reappeared_files();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_cancel_after_start_reloads_durable_progress_and_requires_explicit_refresh() {
        crate::storage::deletion::operations::tests::deletion_cancel_after_start_reloads_durable_progress_and_requires_explicit_refresh();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_cancel_at_database_handoff_reports_partial_files_and_resumes_original_scope() {
        crate::storage::deletion::operations::tests::deletion_cancel_at_database_handoff_reports_partial_files_and_resumes_original_scope();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_cancel_before_confirmation_persists_nothing() {
        crate::storage::deletion::operations::tests::deletion_cancel_before_confirmation_persists_nothing();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_changed_scope_requires_new_review_and_rejects_old_confirmation() {
        crate::storage::deletion::operations::tests::deletion_changed_scope_requires_new_review_and_rejects_old_confirmation();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_cold_pending_review_protects_only_the_target_until_kept() {
        crate::storage::deletion::operations::tests::deletion_cold_pending_review_protects_only_the_target_until_kept();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_confirmed_pipeline_only_acknowledges_after_files_rows_and_wal_complete() {
        crate::storage::deletion::operations::tests::deletion_confirmed_pipeline_only_acknowledges_after_files_rows_and_wal_complete();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_matching_database_copy_cannot_adopt_original_storage_confirmation() {
        crate::storage::deletion::operations::tests::deletion_matching_database_copy_cannot_adopt_original_storage_confirmation();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_partial_changed_contents_remain_visible_but_are_never_automatically_adopted() {
        crate::storage::deletion::operations::tests::deletion_partial_changed_contents_remain_visible_but_are_never_automatically_adopted();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_review_is_read_only_and_wrong_confirmation_never_writes_or_removes() {
        crate::storage::deletion::operations::tests::deletion_review_is_read_only_and_wrong_confirmation_never_writes_or_removes();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_unregistered_contents_require_separate_explicit_decision_before_any_intent() {
        crate::storage::deletion::operations::tests::deletion_unregistered_contents_require_separate_explicit_decision_before_any_intent();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_unstarted_keep_preserves_changed_contents_and_replays_without_claiming_restore()
    {
        crate::storage::deletion::operations::tests::deletion_unstarted_keep_preserves_changed_contents_and_replays_without_claiming_restore();
    }
    #[cfg(any(unix, windows))]
    pub fn directory_request_resumes_after_only_the_folder_permission_changed() {
        crate::storage::deletion::operations::tests::directory_request_resumes_after_only_the_folder_permission_changed();
    }
    #[cfg(any(unix, windows))]
    pub fn directory_request_never_resumes_on_a_substituted_folder() {
        crate::storage::deletion::operations::tests::directory_request_never_resumes_on_a_substituted_folder();
    }
    #[cfg(any(unix, windows))]
    pub fn directory_request_accepts_a_permission_change_during_review() {
        crate::storage::deletion::operations::tests::directory_request_accepts_a_permission_change_during_review();
    }
    #[cfg(any(unix, windows))]
    pub fn directory_request_automatically_finishes_an_accepted_unstarted_request() {
        crate::storage::deletion::operations::tests::directory_request_automatically_finishes_an_accepted_unstarted_request();
    }
    #[cfg(any(unix, windows))]
    pub fn directory_request_recovers_at_folder_boundaries_after_cold_reopen() {
        crate::storage::deletion::operations::tests::directory_request_recovers_at_folder_boundaries_after_cold_reopen();
    }
    #[cfg(any(unix, windows))]
    pub fn directory_request_removes_changed_unknown_files_without_content_reads_or_vacuum() {
        crate::storage::deletion::operations::tests::directory_request_removes_changed_unknown_files_without_content_reads_or_vacuum();
    }
}
#[cfg(any(unix, windows))]
pub mod storage_integration_tests_retained_deletion_relocation_tests {
    pub fn deletion_relocation_approved_model_root_is_required_for_kept_and_completed_history() {
        crate::storage::deletion::relocation::tests::deletion_relocation_approved_model_root_is_required_for_kept_and_completed_history();
    }
    pub fn deletion_relocation_cancel_and_source_reappearance_invalidate_without_removing_new_files(
    ) {
        crate::storage::deletion::relocation::tests::deletion_relocation_cancel_and_source_reappearance_invalidate_without_removing_new_files();
    }
    pub fn deletion_relocation_completed_audio_seals_every_row_and_proof_without_consent_rewrite() {
        crate::storage::deletion::relocation::tests::deletion_relocation_completed_audio_seals_every_row_and_proof_without_consent_rewrite();
    }
    pub fn deletion_relocation_envelope_refuses_missing_changed_or_version_downgraded_native_seal()
    {
        crate::storage::deletion::relocation::tests::deletion_relocation_envelope_refuses_missing_changed_or_version_downgraded_native_seal();
    }
    pub fn deletion_relocation_full_deletion_retains_supersession_and_detached_original_audio() {
        crate::storage::deletion::relocation::tests::deletion_relocation_full_deletion_retains_supersession_and_detached_original_audio();
    }
    pub fn deletion_relocation_immutable_stamp_retains_consent_and_target_but_not_typed_progress_or_fk(
    ) {
        crate::storage::deletion::relocation::tests::deletion_relocation_immutable_stamp_retains_consent_and_target_but_not_typed_progress_or_fk();
    }
    pub fn deletion_relocation_kept_audio_and_meeting_are_preserved_and_not_resumable_consent() {
        crate::storage::deletion::relocation::tests::deletion_relocation_kept_audio_and_meeting_are_preserved_and_not_resumable_consent();
    }
    pub fn deletion_relocation_refuses_reappearance_after_completed_audio_or_full_deletion() {
        crate::storage::deletion::relocation::tests::deletion_relocation_refuses_reappearance_after_completed_audio_or_full_deletion();
    }
    pub fn deletion_relocation_row_and_path_hashes_bind_nulls_consent_and_logical_proof_names() {
        crate::storage::deletion::relocation::tests::deletion_relocation_row_and_path_hashes_bind_nulls_consent_and_logical_proof_names();
    }
    pub fn deletion_relocation_source_root_or_kept_parent_symlink_cannot_be_adopted() {
        crate::storage::deletion::relocation::tests::deletion_relocation_source_root_or_kept_parent_symlink_cannot_be_adopted();
    }
    pub fn deletion_relocation_unknown_recovered_or_corrupt_completed_record_is_not_a_success_hint()
    {
        crate::storage::deletion::relocation::tests::deletion_relocation_unknown_recovered_or_corrupt_completed_record_is_not_a_success_hint();
    }
    pub fn deletion_repeat_moves_flat_identity_history_has_per_record_and_aggregate_caps() {
        crate::storage::deletion::relocation::tests::deletion_repeat_moves_flat_identity_history_has_per_record_and_aggregate_caps();
    }
}
pub mod storage_integration_tests_retained_deletion_renewal_tests {
    #[cfg(any(unix, windows))]
    pub fn renewal_after_commit_unwind_reloads_committed_generation_without_deleting_files() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_after_commit_unwind_reloads_committed_generation_without_deleting_files();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_another_pending_kind_blocks_inspection_and_acceptance_without_changing_evidence()
    {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_another_pending_kind_blocks_inspection_and_acceptance_without_changing_evidence();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_cancelled_or_panicked_before_commit_rolls_back_audit_and_cursor_together() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_cancelled_or_panicked_before_commit_rolls_back_audit_and_cursor_together();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_cannot_replace_original_database_scope_even_after_a_new_file_review() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_cannot_replace_original_database_scope_even_after_a_new_file_review();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_changed_registered_remaining_file_rechecks_new_bytes_but_keeps_original_database_scope(
    ) {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_changed_registered_remaining_file_rechecks_new_bytes_but_keeps_original_database_scope();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_checkpoint_child_fixture() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_checkpoint_child_fixture();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_generation_limit_retains_last_valid_plan_and_does_not_create_an_extra_audit() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_generation_limit_retains_last_valid_plan_and_does_not_create_an_extra_audit();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_immutable_audit_targets_and_paths_reject_updates_deletes_or_post_completion_inserts(
    ) {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_immutable_audit_targets_and_paths_reject_updates_deletes_or_post_completion_inserts();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_internal_staged_file_requires_unknown_consent_and_new_generation_reservations() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_internal_staged_file_requires_unknown_consent_and_new_generation_reservations();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_invalid_reference_policy_cursor_or_audit_progress_refuses_loading_and_file_io() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_invalid_reference_policy_cursor_or_audit_progress_refuses_loading_and_file_io();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_many_remaining_files_store_observations_separately_and_keep_cursor_bounded() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_many_remaining_files_store_observations_separately_and_keep_cursor_bounded();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_multiple_generations_reject_stale_review_and_cold_reload_keeps_linked_plans() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_multiple_generations_reject_stale_review_and_cold_reload_keeps_linked_plans();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_partial_deletion_requires_separate_unknown_consent_and_preserves_original_evidence(
    ) {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_partial_deletion_requires_separate_unknown_consent_and_preserves_original_evidence();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_preexisting_generation_reservation_is_not_overwritten_even_with_unknown_consent()
    {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_preexisting_generation_reservation_is_not_overwritten_even_with_unknown_consent();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_real_lease_cancellation_overrides_caller_and_retains_old_plan() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_real_lease_cancellation_overrides_caller_and_retains_old_plan();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_rejects_foreign_review_without_adopting_its_scope() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_rejects_foreign_review_without_adopting_its_scope();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_rejects_inventory_changes_since_review_and_just_before_commit() {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_rejects_inventory_changes_since_review_and_just_before_commit();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_root_sigkill_at_five_atomic_boundaries_retains_exact_reserved_scope_and_consent()
    {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_root_sigkill_at_five_atomic_boundaries_retains_exact_reserved_scope_and_consent();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_saved_generation_is_used_by_native_preview_execution_and_final_acknowledgement()
    {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_saved_generation_is_used_by_native_preview_execution_and_final_acknowledgement();
    }
    #[cfg(any(unix, windows))]
    pub fn renewal_sigkill_at_five_atomic_boundaries_cold_reopens_without_losing_old_progress_or_new_consent(
    ) {
        crate::storage::deletion::removal::tests::renewal_tests::renewal_sigkill_at_five_atomic_boundaries_cold_reopens_without_losing_old_progress_or_new_consent();
    }
    #[cfg(any(unix, windows))]
    pub fn rootless_renewal_uses_current_format_and_rejects_noncurrent_audit_versions_without_conversion(
    ) {
        crate::storage::deletion::removal::tests::renewal_tests::rootless_renewal_uses_current_format_and_rejects_noncurrent_audit_versions_without_conversion();
    }
}
pub mod storage_integration_tests_retained_deletion_root_renewal_tests {
    #[cfg(any(unix, windows))]
    pub fn root_renewal_native_cold_review_lists_exact_siblings_and_preserves_scoped_fence() {
        crate::storage::deletion::removal::tests::renewal_tests::root_renewal_tests::root_renewal_native_cold_review_lists_exact_siblings_and_preserves_scoped_fence();
    }
    #[cfg(any(unix, windows))]
    pub fn root_renewal_coexisting_current_tree_and_reserved_contents_require_fresh_consent_and_keep_original_evidence(
    ) {
        crate::storage::deletion::removal::tests::renewal_tests::root_renewal_tests::root_renewal_coexisting_current_tree_and_reserved_contents_require_fresh_consent_and_keep_original_evidence();
    }
    #[cfg(any(unix, windows))]
    pub fn root_renewal_precommit_cancellation_retains_both_trees_and_old_progress_atomically() {
        crate::storage::deletion::removal::tests::renewal_tests::root_renewal_tests::root_renewal_precommit_cancellation_retains_both_trees_and_old_progress_atomically();
    }
    #[cfg(any(unix, windows))]
    pub fn root_renewal_committed_plan_cold_reopens_without_forgetting_original_reserved_root() {
        crate::storage::deletion::removal::tests::renewal_tests::root_renewal_tests::root_renewal_committed_plan_cold_reopens_without_forgetting_original_reserved_root();
    }
    #[cfg(any(unix, windows))]
    pub fn root_renewal_second_generation_handles_another_reserved_rename_without_expanding_to_neighbor(
    ) {
        crate::storage::deletion::removal::tests::renewal_tests::root_renewal_tests::root_renewal_second_generation_handles_another_reserved_rename_without_expanding_to_neighbor();
    }
    #[cfg(any(unix, windows))]
    pub fn current_renewal_chain_retains_all_reserved_names_and_requires_fresh_consent_on_reappearance(
    ) {
        crate::storage::deletion::removal::tests::renewal_tests::root_renewal_tests::current_renewal_chain_retains_all_reserved_names_and_requires_fresh_consent_on_reappearance();
    }
    #[cfg(any(unix, windows))]
    pub fn root_renewal_late_historical_root_reappearance_blocks_fixed_plan_and_requires_another_review(
    ) {
        crate::storage::deletion::removal::tests::renewal_tests::root_renewal_tests::root_renewal_late_historical_root_reappearance_blocks_fixed_plan_and_requires_another_review();
    }
}
pub mod storage_integration_tests_retained_deletion_startup_tests {
    #[cfg(any(unix, windows))]
    pub fn current_completed_meeting_reopens_without_rewriting_consent_or_fencing_clean_data() {
        crate::storage::deletion::startup::tests::current_completed_meeting_reopens_without_rewriting_consent_or_fencing_clean_data();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_attention_is_memory_only_and_cold_reopen_rediscovers_without_touching_receipts(
    ) {
        crate::storage::deletion::startup::tests::deletion_startup_attention_is_memory_only_and_cold_reopen_rediscovers_without_touching_receipts();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_attention_schema_does_not_admit_shadow_tables_or_same_name_substitutions(
    ) {
        crate::storage::deletion::startup::tests::deletion_startup_attention_schema_does_not_admit_shadow_tables_or_same_name_substitutions();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_canonical_file_completion_keeps_existing_pending_fence_without_invalid_hint(
    ) {
        crate::storage::deletion::startup::tests::deletion_startup_canonical_file_completion_keeps_existing_pending_fence_without_invalid_hint();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_clean_completed_history_and_unrelated_stale_jobs_allow_ordinary_recovery(
    ) {
        crate::storage::deletion::startup::tests::deletion_startup_clean_completed_history_and_unrelated_stale_jobs_allow_ordinary_recovery();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_completed_audits_are_verified_against_the_active_source_not_ignored_by_marker(
    ) {
        crate::storage::deletion::startup::tests::deletion_startup_completed_audits_are_verified_against_the_active_source_not_ignored_by_marker();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_corrupt_hash_progress_or_forged_audit_marker_is_attention_not_success()
    {
        crate::storage::deletion::startup::tests::deletion_startup_corrupt_hash_progress_or_forged_audit_marker_is_attention_not_success();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_current_v3_scope_switch_keeps_reserved_names_after_completion() {
        crate::storage::deletion::startup::tests::deletion_startup_current_v3_scope_switch_keeps_reserved_names_after_completion();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_exact_sibling_regular_files_links_and_neighbor_names_are_not_adopted() {
        crate::storage::deletion::startup::tests::deletion_startup_exact_sibling_regular_files_links_and_neighbor_names_are_not_adopted();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_final_ack_reappearance_keeps_attention_until_a_new_review() {
        crate::storage::deletion::startup::tests::deletion_startup_final_ack_reappearance_keeps_attention_until_a_new_review();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_reappearance_defers_mutable_recovery_and_never_relabels_unrelated_running_jobs(
    ) {
        crate::storage::deletion::startup::tests::deletion_startup_reappearance_defers_mutable_recovery_and_never_relabels_unrelated_running_jobs();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_reappeared_completed_logical_or_reserved_tree_requires_explicit_review_and_restart(
    ) {
        crate::storage::deletion::startup::tests::deletion_startup_reappeared_completed_logical_or_reserved_tree_requires_explicit_review_and_restart();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_recreated_deleted_database_rows_are_retained_without_adopting_ownership(
    ) {
        crate::storage::deletion::startup::tests::deletion_startup_recreated_deleted_database_rows_are_retained_without_adopting_ownership();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_several_completed_reappearances_can_be_resolved_independently_without_unlocking(
    ) {
        crate::storage::deletion::startup::tests::deletion_startup_several_completed_reappearances_can_be_resolved_independently_without_unlocking();
    }
    #[cfg(any(unix, windows))]
    pub fn deletion_startup_unowned_copied_history_stays_fenced_without_adopting_original_identity()
    {
        crate::storage::deletion::startup::tests::deletion_startup_unowned_copied_history_stays_fenced_without_adopting_original_identity();
    }
}
pub mod storage_integration_tests_retained_meeting_audio_availability_tests {
    pub fn missing_completed_audio_is_scoped_and_documents_stay_writable() {
        crate::storage::meeting_audio::availability::tests::missing_completed_audio_is_scoped_and_documents_stay_writable();
    }
}
pub mod storage_integration_tests_retained_model_profiles_availability_tests {
    pub fn deleted_selected_model_keeps_profiles_readable_and_allows_replacement_after_restart() {
        crate::storage::model_profiles::availability_tests::deleted_selected_model_keeps_profiles_readable_and_allows_replacement_after_restart();
    }
}
pub mod storage_integration_tests_retained_recordings_flac_tests {
    pub fn partial_startup_backup_restores_saved_prefix_without_recovery_history_or_authority() {
        crate::storage::recordings::flac::tests::partial_startup_backup_restores_saved_prefix_without_recovery_history_or_authority();
    }
}
pub mod storage_integration_tests_retained_recordings_wav_compatibility_tests {
    pub fn recovered_audio_deletion_distinguishes_registered_output_from_retained_native_source() {
        crate::storage::recordings::wav::compatibility_tests::recovered_audio_deletion_distinguishes_registered_output_from_retained_native_source();
    }
}
pub mod storage_integration_tests_retained_salvage_tests {
    pub fn verified_deleted_audio_retains_its_status_through_salvage_and_backup() {
        crate::storage::salvage::tests::verified_deleted_audio_retains_its_status_through_salvage_and_backup();
    }
}
