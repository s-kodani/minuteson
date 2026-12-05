//! Desktop IPC and worker admission for Markdown minutes generation.
pub(crate) mod commands;
use crate::analysis_worker::{job_context::JobContext, runners::JobRunner};
use mon_contracts::ProcessingError;
pub(crate) use mon_processing::generation::{enqueue_markdown, StartRequest};
#[cfg(all(test, windows))]
pub(crate) use mon_processing::generation::{llama, markdown_job};

pub(crate) struct Runner;

impl JobRunner for Runner {
    fn run(&self, context: &JobContext<'_>) -> Result<(), ProcessingError> {
        mon_processing::generation::run(context, &|runtime| {
            crate::internal_logs::runtime(&runtime);
            context.emit("minutes-runtime-progress", runtime);
        })
        .map(|_| ())
        .map_err(ProcessingError::from)
    }
}
