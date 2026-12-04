use super::JobContext;
use crate::storage::{KnownInput, RecordedAudioPlan, TrackPlan};
use mon_media::playback::PreparedAudio;
use std::path::PathBuf;

pub struct AudioInputs<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub fn audio(&'a self) -> AudioInputs<'a, 'job> {
        AudioInputs(self)
    }
}

impl AudioInputs<'_, '_> {
    pub fn recorded_input(&self) -> Result<(RecordedAudioPlan, Option<KnownInput>), String> {
        self.0.storage.recorded_analysis_input(self.0.meeting_id())
    }

    pub fn verify_retained(
        &self,
        cancelled: &impl Fn() -> bool,
    ) -> Result<RecordedAudioPlan, String> {
        self.0
            .storage
            .verify_canonical_audio_retained(self.0.meeting_id(), cancelled)
    }

    pub fn verify_mix_sources(&self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        self.0
            .storage
            .verify_meeting_mix_sources(self.0.meeting_id(), cancelled)
    }

    pub fn prepare_track(
        &self,
        track: &TrackPlan,
        cancelled: &impl Fn() -> bool,
    ) -> Result<PreparedAudio, String> {
        self.0
            .storage
            .prepare_analysis_track(self.0.meeting_id(), track, cancelled)
    }

    pub fn mix_path(&self, track: &TrackPlan) -> Result<PathBuf, String> {
        self.0.storage.meeting_mix_path(self.0.meeting_id(), track)
    }
}
