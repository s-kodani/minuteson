//! Runs storage tests with the Desktop implementations they exercise.

macro_rules! desktop_tests {
    ($suite:path; $($(#[$attr:meta])* $name:ident),+ $(,)?) => {
        use $suite as suite;

        $(
            #[test]
            $(#[$attr])*
            fn $name() {
                crate::storage_integration_tests::real_admission::install();
                crate::storage_integration_tests::desktop_hooks::install();
                suite::$name();
            }
        )+
    };
}

#[cfg(target_os = "macos")]
mod startup_admission {
    desktop_tests!(mon_storage::storage::deletion::relocation::receiver::startup_admission::tests;
        deletion_startup_admission_requires_current_immutable_hash_and_rejects_old_shape,
        deletion_startup_admission_checkpointed_wal_mode_and_uri_characters_create_no_controls,
        deletion_startup_admission_crashed_wal_committed_frames_are_read_without_control_mutation,
        read_cache_sigkill_during_owned_wal_copy_reopens_bootstrap_and_preserves_source_and_meeting,
        read_copy_ready_marker_is_complete_at_publication_and_never_overwrites_existing_material,
        #[ignore = "child process only; owned synthetic read-copy checkpoint required"]
        read_cache_sigkill_copy_child,
        deletion_startup_admission_orphan_index_or_rollback_journal_refuses_without_recovery_writes,
        deletion_startup_admission_control_appearance_after_anchor_is_not_adopted,
        deletion_startup_admission_file_content_change_during_read_is_rejected_without_repair,
        #[ignore = "child process only; synthetic WAL fixture handoff required"]
        deletion_startup_admission_wal_child,
    );
}

mod model_profiles {
    desktop_tests!(mon_storage::storage::model_profiles::tests;
        profile_application_three_engines_keep_parameters_other_profiles_meetings_and_fixed_jobs,
        profile_application_high_accuracy_is_separate_and_exact_retry_does_not_duplicate_or_overwrite_newer_head,
        profile_application_stale_settings_head_or_altered_review_cannot_write,
        profile_application_transaction_failure_and_late_cancellation_roll_back_preferences_components_and_heads,
        profile_application_missing_failed_or_nonlatest_compatibility_never_executes_or_becomes_applied,
        profile_application_rechecks_current_model_and_trial_artifacts_without_changing_original_data,
        profile_application_manual_preferences_and_new_trials_mark_configuration_outdated_without_rewriting_history,
        profile_application_corrupted_heads_and_rehashed_invalid_component_are_not_silently_repaired,
        profile_application_current_reopen_keeps_settings_and_backup_excludes_profile_history,
        profile_application_backup_maintenance_blocks_publication_and_later_application_preserves_snapshot,
        asr_models_switch_in_the_same_profile_and_execute_the_common_pipeline,
    );
    mod jobs {
        desktop_tests!(mon_storage::storage::model_profiles::tests::jobs;
            minutes_admission_uses_sealed_metadata_and_worker_rejects_missing_model_before_inference,
            minutes_admission_rejects_unselected_paths_and_changed_settings_without_file_reads,
            managed_jobs_all_three_engines_bind_partial_or_complete_profile_without_running_a_trial,
            managed_jobs_current_model_vad_executable_library_manifest_and_trial_artifact_mutations_cannot_enqueue,
            managed_jobs_stale_numeric_settings_manual_paths_other_profile_and_cancellation_cannot_bypass_application,
            managed_jobs_transaction_gate_rejects_removed_or_forged_proof_and_head_changes_for_all_three_engines,
            managed_jobs_fixed_execution_and_same_operation_survive_head_settings_and_trial_changes,
            managed_jobs_runtime_refuses_mutated_package_before_any_child_process_and_preserves_fixed_spec,
            managed_jobs_separation_flow_uses_old_proof_after_new_application,
            cpu_thread_tuning_keeps_started_flow_conditions_and_new_jobs_use_new_threads,
            managed_jobs_portable_decoder_accepts_other_supported_target_but_rejects_tampered_hash_roles_and_mixed_paths,
            managed_jobs_retry_all_three_engines_keeps_old_conditions_after_profile_changes,
            managed_jobs_plan_save_rechecks_current_head_and_never_commits_a_stale_plan,
            managed_jobs_diarization_and_minutes_runtime_reject_untracked_library_mutation_before_launch,
            automatic_merge_tuning_keeps_started_flow_conditions_and_new_jobs_use_new_threshold,
            checks_recorded_with_one_thread_still_apply_start_jobs_and_restore,
            jobs_saved_without_resident_worker_information_stop_with_the_same_explanation,
        );
    }
    mod portable {
        desktop_tests!(mon_storage::storage::model_profiles::tests::portable;
            portable_catalog_retains_download_origin_without_availability_or_current_host_execution,
            portable_model_catalog_preserves_unused_packages_all_versions_and_both_numeric_profiles_without_paths_or_execution,
            portable_model_catalog_rejects_unknown_fields_hash_roles_missing_packages_duplicate_heads_and_invalid_numeric_conditions,
            portable_model_catalog_rejects_corrupt_unused_package_but_current_backup_is_independent,
            portable_model_catalog_checks_superseded_profile_and_never_repairs_it_or_changes_current_head,
            portable_model_catalog_cancellation_is_read_only_and_defaults_are_complete_without_managed_models,
        );
    }
    mod vad {
        desktop_tests!(mon_storage::storage::model_profiles::tests::vad;
            vad_tuning_is_atomic_and_keeps_fixed_jobs_and_other_settings,
            vad_tuning_rejects_foreign_engine_invalid_ranges_and_cancellation,
        );
    }
    mod diarization_threads {
        desktop_tests!(mon_storage::storage::model_profiles::tests::diarization_threads;
            cpu_thread_tuning_is_atomic_idempotent_and_keeps_models_quality_and_other_profiles,
            cpu_thread_tuning_rejects_invalid_counts_other_models_and_changed_conditions,
        );
    }
    mod diarization_threshold {
        desktop_tests!(mon_storage::storage::model_profiles::tests::diarization_threshold;
            automatic_merge_tuning_is_bound_atomic_and_keeps_started_jobs_and_other_settings,
            automatic_merge_tuning_rejects_unselected_models_forgery_stale_input_and_cancellation,
        );
    }
}

mod transcription {
    desktop_tests!(mon_storage::storage::transcription::tests;
        transcription_continuous_publication_is_atomic_and_does_not_resume_staged_output,
        guarded_transcription_finishes_with_review_ranges_instead_of_publishing_repetition,
        corrected_source_is_sealed_in_new_jobs_and_legacy_plan_bytes_keep_their_shape,
        corrected_sealed_input_ignores_retired_piecewise_clock_after_publication,
        retry_after_engine_failure_reuses_only_durable_units_and_preserves_edits,
        retry_preflight_rejects_changed_files_and_checkpoint_without_new_job,
        durable_units_pause_resume_and_publish_a_candidate_without_replacing_edits,
        changed_source_model_and_checkpointed_output_are_rejected,
        user_pause_is_not_resumed_by_recording_and_candidate_completion_is_atomic,
        #[ignore = "requires MON_WHISPER_CLI, MON_WHISPER_MODEL and MON_WHISPER_INPUT_CAF"]
        real_whisper_worker_persists_output_checkpoint_and_candidate,
        resident_transcription_keeps_durable_units_across_cold_resume,
    );
    mod version_4 {
        desktop_tests!(mon_storage::storage::transcription::tests::version_4;
            new_jobs_still_freeze_v4_for_whisper_and_reazon_speech,
            v4_fixed_bytes_cold_resume_and_retry_preserve_edited_results,
        );
    }
}
