use super::JobContext;
use crate::storage::{minutes_markdown::MarkdownDocument, MinutesInput};

pub(crate) struct MinutesInputs<'a, 'job>(&'a JobContext<'job>);
pub(crate) struct MinutesResult<'a, 'job>(&'a JobContext<'job>);

impl<'a, 'job> JobContext<'job> {
    pub(crate) fn minutes_inputs(&'a self) -> MinutesInputs<'a, 'job> {
        MinutesInputs(self)
    }

    pub(crate) fn minutes_result(&'a self) -> MinutesResult<'a, 'job> {
        MinutesResult(self)
    }
}

impl MinutesInputs<'_, '_> {
    pub(crate) fn load(&self) -> Result<MinutesInput, String> {
        self.0.storage.load_minutes_input(self.0.job_id())
    }
}

impl MinutesResult<'_, '_> {
    pub(crate) fn finish(
        &self,
        completed_units: i64,
        markdown: String,
    ) -> Result<MarkdownDocument, String> {
        self.0
            .storage
            .finish_minutes_markdown(self.0.job_id(), completed_units, markdown)
    }
}
