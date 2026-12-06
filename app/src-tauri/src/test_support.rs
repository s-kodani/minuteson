//! Shared inputs for native unit tests.
//! Storage-owned helpers are re-exported so existing Desktop tests keep their paths.
//! The definitions live in `storage::test_support` and are compiled only for tests.

pub(crate) use crate::storage::test_support::never_cancelled;
