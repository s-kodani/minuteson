.DEFAULT_GOAL := check

.PHONY: check test lint lint-rust lint-app lint-python build-macos-probe check-app check-browser prepare-capture-core check-caf-playback check-capture-clock check-input-levels check-input-status check-input-history check-input-journal check-capture-test check-microphone-recovery check-system-recovery check-capture-ending check-pc-only-capture check-recording-raw-prefix check-speaker-embedding check-diarization-helper build-rust-tests test-rust test-rust-quick test-rust-heavy test-rust-focused

# Rust のテストは CI と同じ分け方と選び方で実行する。ワークスペースの全ライブラリを
# tools/mon_ci_native_tests.py（cargo-nextest と tools/rust-test-suites.json の filterset）が
# 1回のビルドで実行する。手順は docs/guides/testing.md を参照する。
# 名前を指定した ignored のテストを実行する。一致するテストが0件なら失敗する。
RUST_IGNORED_TEST := cargo nextest run --locked --lib --run-ignored only --no-tests=fail
# quick は配布用の資材がなくてもビルドできるようにする。環境変数の TAURI_CONFIG があればそれを使う。
NO_RESOURCES_TAURI_CONFIG := {"bundle":{"resources":null,"externalBin":null,"active":false}}

# テストが製品の起動名へコピーする偽のワーカー（crates/mon-test-worker）は、ライブラリのテストのビルドには含まれない。
FAKE_WORKER := cargo build -p mon-test-worker --locked

build-rust-tests:
	cargo test --workspace --locked --no-run
	$(FAKE_WORKER)

test-rust:
	python3 tools/mon_ci_native_tests.py --suite full --all-targets

# CI の quick と同じく、4時間分の合成テストは heavy に分類してあり、full（make test-rust）で実行する。
test-rust-quick: export TAURI_CONFIG ?= $(NO_RESOURCES_TAURI_CONFIG)
test-rust-quick:
	python3 tools/mon_ci_native_tests.py --suite quick --all-targets --timings-json output/rust-tests/quick/timings.json

test-rust-heavy:
	python3 tools/mon_ci_native_tests.py --suite heavy --timings-json output/rust-tests/heavy/timings.json

test-rust-focused:
	$(if $(strip $(RUST_TEST_FILTER)),,$(error RUST_TEST_FILTER にテスト名の一部を指定してください))
	$(FAKE_WORKER)
	cargo nextest run --workspace --locked --lib --no-tests=fail "$(RUST_TEST_FILTER)"

check: lint test build-macos-probe check-app check-browser check-caf-playback check-capture-clock check-input-levels check-input-status check-input-history check-input-journal check-capture-test check-microphone-recovery check-system-recovery check-capture-ending check-pc-only-capture check-recording-raw-prefix check-single-wav check-speaker-embedding check-diarization-helper

.PHONY: check-single-wav
check-single-wav: build-macos-probe
	cargo test --locked -p mon-storage --lib swift_generated_single_wav_fixture_can_be_published_and_reopened -- --ignored

prepare-capture-core:
	sh probes/macos-capture/build-core.sh

check-pc-only-capture: prepare-capture-core
	cargo test --locked -p mon-storage --lib swift_generated_pc_only_capture -- --ignored

check-recording-raw-prefix: prepare-capture-core
	$(RUST_IGNORED_TEST) -p mon-storage swift_dense_capture_clock_roundtrip_finalizes_replays_and_restores_over_legacy_capacity
	$(RUST_IGNORED_TEST) -p mon-desktop swift_generated_recording_segments_bind_actual_storage_and_encode_flac_without_rewriting_raw
	$(RUST_IGNORED_TEST) -p mon-integration-tests partial_recovery_owned_sigkill_checkpoints_automatically_save_only_sealed_prefix
	$(RUST_IGNORED_TEST) -p mon-integration-tests flac_relocation_owned_sigkill_cold_resume_keeps_receipts_and_unknown_files
	$(RUST_IGNORED_TEST) -p mon-integration-tests flac_relocation_partial_owned_sigkill_resumes_with_fresh_consent_and_current_document

check-input-journal: prepare-capture-core
	@mon_journal_dir=$$(mktemp -d /tmp/mon-input-journal.XXXXXX) || exit 1; \
	trap 'rm -f "$$mon_journal_dir/input-events.json" "$$mon_journal_dir/input-journal-status.json"; rmdir "$$mon_journal_dir"' EXIT; \
	env MON_INPUT_JOURNAL_FIXTURE_DIR="$$mon_journal_dir" SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift test --package-path probes/macos-capture --disable-sandbox --filter InputEventJournalTests/testPolicyTransitionsAreRetainedWithoutHeartbeatAndSealedWithoutRendering && \
	env MON_INPUT_JOURNAL_FIXTURE_DIR="$$mon_journal_dir" $(RUST_IGNORED_TEST) -p mon-recording swift_generated_input_journal

check-input-history: prepare-capture-core
	@mon_history_dir=$$(mktemp -d /tmp/mon-input-history.XXXXXX) || exit 1; \
	trap 'rm -f "$$mon_history_dir/input-status.json" "$$mon_history_dir/input-notices.json" "$$mon_history_dir/input-notices.lock"; rmdir "$$mon_history_dir"' EXIT; \
	env MON_INPUT_HISTORY_FIXTURE_DIR="$$mon_history_dir" SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift test --package-path probes/macos-capture --disable-sandbox --filter InputEventHistoryTests/testBothRapidTransitionsSurviveOneHeartbeatAndExportForRust && \
	env MON_INPUT_HISTORY_FIXTURE_DIR="$$mon_history_dir" $(RUST_IGNORED_TEST) -p mon-recording swift_generated_input_history

check-speaker-embedding:
	sh probes/speaker-embedding/check.sh

check-diarization-helper:
	sh probes/diarization-helper/check.sh

check-capture-ending: prepare-capture-core
	cargo test --locked -p mon-storage --lib swift_generated_capture_ending -- --ignored

check-system-recovery: prepare-capture-core
	@mon_system_dir=$$(mktemp -d /tmp/mon-system-recovery.XXXXXX) || exit 1; \
	trap 'rm -f "$$mon_system_dir/manifest.json" "$$mon_system_dir/microphone.caf" "$$mon_system_dir/system.caf"; rmdir "$$mon_system_dir"' EXIT; \
	env MON_SYSTEM_RECOVERY_FIXTURE_DIR="$$mon_system_dir" SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift test --package-path probes/macos-capture --disable-sandbox --filter SystemAudioRecoveryTests/testNormalRecorderRebindsWithoutAdoptingOldErrorsOrPCMAndExportsRealCAF && \
	env MON_SYSTEM_RECOVERY_FIXTURE_DIR="$$mon_system_dir" $(RUST_IGNORED_TEST) -p mon-storage swift_system_rebinding_retains_pcm_gap_and_continuous_microphone

check-input-status: prepare-capture-core
	@mon_status_dir=$$(mktemp -d /tmp/mon-input-status.XXXXXX) || exit 1; \
	trap 'rm -f "$$mon_status_dir/input-status.json" "$$mon_status_dir/input-notices.json" "$$mon_status_dir/input-notices.lock"; rmdir "$$mon_status_dir"' EXIT; \
	env MON_INPUT_STATUS_FIXTURE_DIR="$$mon_status_dir" SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift test --package-path probes/macos-capture --disable-sandbox --filter InputStatusTests/testSwiftBindingHeartbeatPublishesActualPolicyAndExportsForNativeReader && \
	env MON_INPUT_STATUS_FIXTURE_DIR="$$mon_status_dir" $(RUST_IGNORED_TEST) -p mon-recording swift_generated_input_status

check-app:
	python3 tools/mon_contracts.py --check
	python3 tools/mon_model_catalog.py --check
	npm --prefix app run check:contracts
	npm --prefix app run build
	npm --prefix app test
	cd app/src-tauri && cargo fmt --check
	$(MAKE) test-rust

check-browser:
	npm --prefix app run test:browser

check-caf-playback: prepare-capture-core
	@mon_preview_dir=$$(mktemp -d /tmp/mon-caf-preview.XXXXXX) || exit 1; \
	trap 'rm -f "$$mon_preview_dir/source.caf" "$$mon_preview_dir/result.caf"; rmdir "$$mon_preview_dir"' EXIT; \
	env SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift probes/macos-capture/Tests/CafWriterSmoke.swift --preview-fixtures "$$mon_preview_dir" && \
	env MON_PREVIEW_FIXTURE_DIR="$$mon_preview_dir" cargo test --locked -p mon-media --lib avfoundation_generated_caf -- --ignored

check-capture-clock: prepare-capture-core
	@mon_clock_dir=$$(mktemp -d /tmp/mon-capture-clock.XXXXXX) || exit 1; \
	trap 'rm -f "$$mon_clock_dir/manifest.json" "$$mon_clock_dir/microphone.caf" "$$mon_clock_dir/system.caf"; rmdir "$$mon_clock_dir"' EXIT; \
	env MON_CAPTURE_CLOCK_FIXTURE_DIR="$$mon_clock_dir" SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift test --package-path probes/macos-capture --disable-sandbox --filter CaptureClockFixtureTests/testSwiftCaptureClockFixtureRoundTripsRealPCMAndExportsActualManifest && \
	env MON_CAPTURE_CLOCK_FIXTURE_DIR="$$mon_clock_dir" cargo test --locked -p mon-storage --lib swift_generated_capture_clock_manifest -- --ignored

check-input-levels: prepare-capture-core
	@mon_level_dir=$$(mktemp -d /tmp/mon-input-level.XXXXXX) || exit 1; \
	trap 'rm -f "$$mon_level_dir/input-levels.json"; rmdir "$$mon_level_dir"' EXIT; \
	env MON_INPUT_LEVEL_FIXTURE_DIR="$$mon_level_dir" SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift test --package-path probes/macos-capture --disable-sandbox --filter InputLevelTests/testSwiftLevelPublicationAndManifestExclusion && \
	env MON_INPUT_LEVEL_FIXTURE_DIR="$$mon_level_dir" cargo test --locked -p mon-media --lib swift_generated_input_levels -- --ignored

check-capture-test: prepare-capture-core
	@mon_test_dir=$$(mktemp -d /tmp/mon-capture-test.XXXXXX) || exit 1; \
	trap 'rm -f "$$mon_test_dir/manifest.json" "$$mon_test_dir/microphone.caf" "$$mon_test_dir/system.caf"; rmdir "$$mon_test_dir"' EXIT; \
	env MON_CAPTURE_TEST_FIXTURE_DIR="$$mon_test_dir" SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift test --package-path probes/macos-capture --disable-sandbox --filter CaptureTestWindowTests/testSwiftFiveSecondWindowWritesOnlySelectedFramesAndExportsPrivateManifest && \
	env MON_CAPTURE_TEST_FIXTURE_DIR="$$mon_test_dir" $(RUST_IGNORED_TEST) -p mon-recording swift_generated_five_second_test

check-microphone-recovery: prepare-capture-core
	@mon_recovery_dir=$$(mktemp -d /tmp/mon-microphone-recovery.XXXXXX) || exit 1; \
	trap 'rm -f "$$mon_recovery_dir/manifest.json" "$$mon_recovery_dir/microphone.caf" "$$mon_recovery_dir/system.caf"; rmdir "$$mon_recovery_dir"' EXIT; \
	env MON_MICROPHONE_RECOVERY_FIXTURE_DIR="$$mon_recovery_dir" SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift test --package-path probes/macos-capture --disable-sandbox --filter MicrophoneRecoveryTests/testSyntheticCAFAppendsAcrossVerifiedBindingsWithoutOverwritingOrPadding && \
	env MON_MICROPHONE_RECOVERY_FIXTURE_DIR="$$mon_recovery_dir" $(RUST_IGNORED_TEST) -p mon-storage swift_microphone_rebinding_retains_pcm_gap_and_other_track_through_database_finalization

test:
	python3 -m unittest discover -s tests -v

# clippy の警告は失敗にする。CI の native ジョブ（Windows・macOS）と同じ2回の実行。
# --all-targets は test-support を有効にするため、製品の構成（test-support なし）は2回目で確かめる。
lint-rust:
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo clippy --workspace --locked -- -D warnings

# ESLint の警告は失敗にする（app/eslint.config.mjs）。CI の browser ジョブ（Frontend lint, tests and build）と同じ実行。
lint-app:
	npm --prefix app run lint

# ruff の警告は失敗にする（ruff.toml）。構文エラーも検出する。版は tools/requirements-lint.txt で固定する。
# 手元では `python3 -m pip install -r tools/requirements-lint.txt` で導入する。
lint-python:
	ruff check tools tests

lint: lint-rust lint-app lint-python
	python3 tools/mon_eval.py validate
	plutil -lint probes/macos-capture/Info.plist
	plutil -lint probes/macos-capture/PrivacyInfo.xcprivacy
	cd probes/macos-capture && swift format lint --strict -r Sources Tests Package.swift

build-macos-probe: prepare-capture-core
	cd probes/macos-capture && env SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift build --disable-sandbox
	cd probes/macos-capture && env SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift test --disable-sandbox
	cd probes/macos-capture && env SWIFTPM_MODULECACHE_OVERRIDE=/tmp/mon-swift-module-cache CLANG_MODULE_CACHE_PATH=/tmp/mon-clang-module-cache swift Tests/CafWriterSmoke.swift

.PHONY: check-docs check-security

check-docs:
	python3 tools/mon_docs.py
	lychee 'docs/**/*.md' README.md SECURITY.md

check-security:
	python3 tools/mon_security.py tools
	actionlint -shellcheck=''
	gitleaks git --redact=100 --config .gitleaks.toml
	python3 tools/mon_security.py scan
