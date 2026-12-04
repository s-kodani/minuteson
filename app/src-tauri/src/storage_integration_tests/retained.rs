//! Desktop-hosted retained tests that cannot compile inside mon-storage live here.
//!
//! Parent-module `#[path]` hosting is not used yet where tests need crate-private storage
//! parents and desktop modules at once. Those cases keep running from mon-storage `--tests`
//! (AnalysisController leases use `mon_storage::test_support::maintenance`).

#[cfg(test)]
mod test_support_prelude {
    pub(crate) use mon_storage::test_support;
}
