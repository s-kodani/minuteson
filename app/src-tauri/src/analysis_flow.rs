//! Desktop IPC for the durable analysis flow, whose coordinator is in
//! `mon-processing`.
pub(crate) mod commands;

#[cfg(test)]
pub(crate) use mon_processing::analysis_flow::advance_selected_for_test;
#[cfg(all(test, windows))]
pub(crate) use mon_processing::analysis_flow::prepare;
pub(crate) use mon_processing::analysis_flow::{
    advance, continue_flow, prepare_followup, regenerate,
};
