//! Desktop IPC for the durable analysis flow, whose coordinator is in
//! `mon-processing`.
pub(crate) mod commands;

pub(crate) use mon_processing::analysis_flow::{
    advance, continue_flow, prepare_followup, regenerate,
};
#[cfg(test)]
pub(crate) use mon_processing::analysis_flow::{advance_selected_for_test, prepare};
