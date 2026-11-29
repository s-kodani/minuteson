use super::JobContext;
use crate::playback::PreparedAudio;
use crate::storage::{KnownInput, RecordedAudioPlan, TrackPlan};
use std::path::PathBuf;

pub(crate) struct AudioInputs<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub(crate) fn audio(&'a self) -> AudioInputs<'a, 'job> {
        AudioInputs(self)
    }
}

impl AudioInputs<'_, '_> {
    pub(crate) fn recorded_input(&self) -> Result<(RecordedAudioPlan, Option<KnownInput>), String> {
        self.0.storage.recorded_analysis_input(self.0.meeting_id())
    }

    pub(crate) fn verify_retained(
        &self,
        cancelled: &impl Fn() -> bool,
    ) -> Result<RecordedAudioPlan, String> {
        self.0
            .storage
            .verify_canonical_audio_retained(self.0.meeting_id(), cancelled)
    }

    pub(crate) fn verify_mix_sources(&self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        self.0
            .storage
            .verify_meeting_mix_sources(self.0.meeting_id(), cancelled)
    }

    pub(crate) fn prepare_track(
        &self,
        track: &TrackPlan,
        cancelled: &impl Fn() -> bool,
    ) -> Result<PreparedAudio, String> {
        self.0
            .storage
            .prepare_analysis_track(self.0.meeting_id(), track, cancelled)
    }

    pub(crate) fn mix_path(&self, track: &TrackPlan) -> Result<PathBuf, String> {
        self.0.storage.meeting_mix_path(self.0.meeting_id(), track)
    }
}
