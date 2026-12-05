//! Storage tests that need the real admission gate, and later startup and
//! processing, in one test process. Product builds compile an empty library.
#[cfg(test)]
mod storage_integration_tests;
