use super::JobContext;
use crate::{
    diarization::{embedding::ExtractorConfig, sherpa::SherpaConfig},
    internal_logs::Context,
    local_engine::resident,
    speaker_features::Session,
    storage::RecordedAudioPlan,
};

pub(crate) struct FeatureInputs<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub(crate) fn speaker_features(&'a self) -> FeatureInputs<'a, 'job> {
        FeatureInputs(self)
    }
}

impl<'a> FeatureInputs<'a, '_> {
    pub(crate) fn session(
        &self,
        engine: &'a SherpaConfig,
        extractor: &'a ExtractorConfig,
        source: &'a RecordedAudioPlan,
        runtime: Option<&resident::Snapshot>,
        log_context: Context,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Session<'a>, String> {
        Session::new(
            self.0.storage,
            self.0.meeting_id(),
            engine,
            extractor,
            source,
            runtime,
            log_context,
            cancelled,
        )
    }
}
