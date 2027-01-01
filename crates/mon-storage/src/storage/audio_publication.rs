//! Verified publication and source retirement for newly captured/imported audio.
use super::*;
pub(in crate::storage) mod cleanup;
#[cfg(test)]
#[path = "../storage_integration_tests/retained/audio_publication/cleanup_tests.rs"]
mod cleanup_tests;

mod direct;
pub(in crate::storage) mod inputs;
mod mix;
#[cfg(any(test, feature = "test-support"))]
pub(in crate::storage) mod tests;
pub(in crate::storage) mod writer;

impl Storage {
    // 試験用（test・test-support）でだけ使う。製品の構成では使われない。
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    pub(crate) fn finish_pending_meeting_audio(&self) -> Result<(), String> {
        self.finish_pending_audio(false)
    }
    pub fn finish_pending_import_audio(&self) -> Result<(), String> {
        self.finish_pending_audio(true)
    }
    fn finish_pending_audio(&self, imports_only: bool) -> Result<(), String> {
        let meetings: Vec<String> = {
            let db = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            let unreserved = meeting_access::unreserved_sql(&db, "m.id")?;
            let mut q=db.prepare(&format!("SELECT m.id FROM meetings m LEFT JOIN meeting_audio_commits a ON a.meeting_id=m.id
                WHERE m.lifecycle IN ('recorded','imported') AND (a.phase IS NULL OR a.phase!='cleaned') AND (?1=0 OR m.source_type='audio_import')
                AND (EXISTS(SELECT 1 FROM recording_sessions r WHERE r.meeting_id=m.id AND r.audio_manifest_hash IS NOT NULL)
                     OR EXISTS(SELECT 1 FROM audio_imports i WHERE i.meeting_id=m.id AND i.state='ready')){unreserved} ORDER BY m.id")).map_err(|e|e.to_string())?;
            let rows = q
                .query_map([imports_only], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
        };
        let mut first_error = None;
        for meeting in meetings {
            let result = (|| {
                let may_finalize = {
                    let db = self
                        .connection
                        .lock()
                        .map_err(|_| "DBロックを取得できません")?;
                    !super::deletion::fence::audio_pending(&db, &meeting)?
                        && !super::deletion::audio::source_deleted(&db, &meeting)?
                        && !super::salvage_schema::meeting(&db, &meeting)?
                            .is_some_and(|record| record.audio_unavailable.is_some())
                };
                if may_finalize {
                    self.publish_single_wav(&meeting, &|| false, &|_, _| {})?;
                }
                Ok::<_, String>(())
            })();
            if let Err(error) = result {
                self.startup_diagnostic(Some(&meeting), "audio_recovery", &error);
                mon_core::observation::report_error("audio_recovery", &error);
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
    /// Finalize verified canonical audio before publishing it to readers.
    pub(crate) fn publish_single_wav(
        &self,
        meeting: &str,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(u64, u64),
    ) -> Result<(), String> {
        self.publish_wav_with_cleanup(meeting, cancelled, progress, true, None, None)
    }

    pub(super) fn publish_wav_with_cleanup(
        &self,
        meeting: &str,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(u64, u64),
        resume: bool,
        // 同じ呼び出しで照合した正式音声があれば、削除前にもう一度読まない。
        verified: Option<&dyn Fn() -> Result<RecordedAudioPlan, String>>,
        // 実行中の取り込みが読んだファイル。無い場合（復旧）は中身を読んで照合する。
        imported: Option<&super::imports::ImportFiles>,
    ) -> Result<(), String> {
        let _owner = self.begin_meeting_work(meeting, "audio_cleanup", None)?;
        let existing = {
            let db = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            super::deletion::audio::require_source(&db, meeting)?;
            super::meeting_audio::read(&db, meeting)?
        };
        let mut read_back = None;
        if existing.is_none()
            && !self.adopt_import_wav(meeting, cancelled, progress, imported, &mut read_back)?
        {
            let plan = self.build_pending_meeting_wav(meeting, cancelled, progress)?;
            let source = {
                let db = self
                    .connection
                    .lock()
                    .map_err(|_| "DBロックを取得できません")?;
                inputs::read(&db, meeting)?
            };
            let track = &plan.tracks[0];
            let c = &track.chunks[0];
            mon_core::observation::stage_for("import", "import_verifying_audio", None, "bytes");
            mon_core::observation::stage_for("recording_save", "verifying_audio", None, "bytes");
            self.verify_meeting_asset_cancellable(meeting, &c.asset_id, &c.hash, cancelled)?;
            let path = self.meeting_mix_path(meeting, track)?;
            let mut cleanup = Vec::new();
            cleanup::inventory(self, meeting, Some(&source), &path, &mut cleanup, cancelled)?;
            if cancelled() {
                return Err("音声保存を中断しました。原音声は保持しています".into());
            }
            mon_core::observation::stage_for("import", "import_committing_audio", None, "files");
            mon_core::observation::stage_for("recording_save", "committing_audio", None, "files");
            let mut db = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            let tx = db.transaction().map_err(|e| e.to_string())?;
            if inputs::read(&tx, meeting)? != source {
                return Err("保存中に入力音声が変更されました".into());
            }
            tx.execute("INSERT INTO meeting_audio_commits(meeting_id,track_id,manifest_asset_id,manifest_hash,frames,source_json,cleanup_json,phase,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'committed',?8)",
                params![meeting,track.id,plan.manifest_asset_id,plan.manifest_hash,c.frames,serde_json::to_string(&source).map_err(|e|e.to_string())?,serde_json::to_string(&cleanup).map_err(|e|e.to_string())?,now_ms()?]).map_err(|e|e.to_string())?;
            tx.execute("UPDATE audio_tracks SET processing_config_json=json_set(processing_config_json,'$.policy',?2) WHERE id=?1",params![track.id,super::meeting_audio::POLICY]).map_err(|e|e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
        }
        mon_core::observation::stage_for("import", "import_cleaning_intermediates", None, "files");
        mon_core::observation::stage_for("recording_save", "cleaning_intermediates", None, "files");
        let read_back = read_back.map(|audio| {
            move || {
                audio.require_unchanged(self, meeting)?;
                self.canonical_audio_plan(meeting)
            }
        });
        cleanup::finish(
            self,
            meeting,
            resume && existing.is_some(),
            verified.or(read_back.as_ref().map(|read_back| read_back as _)),
            cancelled,
        )?;
        self.clear_startup_diagnostic(meeting, "audio_recovery");
        Ok(())
    }
}
