//! Typed fixed-data reconstruction. Results stay in private restore staging;
//! this module does not publish meetings or make missing engines available.
#[cfg(any(test, feature = "test-support"))]
use super::restore_ids::RestoreIds;
use super::*;
use serde_json::Value;

pub(in crate::storage::backup) mod workspace;

pub(super) struct Definition {
    pub domain: &'static str,
    pub meeting: String,
    pub old: String,
    pub lineage: Option<&'static str>,
}

pub(super) fn visit_definitions(
    source: &Connection,
    cancelled: &impl Fn() -> bool,
    visit: &mut impl FnMut(Definition) -> Result<(), String>,
) -> Result<(), String> {
    for sql in ["SELECT meeting_id,config_json FROM analysis_revisions"] {
        let mut query = source.prepare(sql).map_err(|e| e.to_string())?;
        let mut rows = query.query([]).map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            check_cancelled(cancelled)?;
            let meeting: String = row.get(0).map_err(|e| e.to_string())?;
            let text: String = row.get(1).map_err(|e| e.to_string())?;
            let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            for key in ["sourceRecognitionLineages", "manualAssignmentLineages"] {
                if let Some(lineages) = value.get(key) {
                    let lineages: Vec<String> =
                        serde_json::from_value(lineages.clone()).map_err(|e| e.to_string())?;
                    for old in lineages {
                        visit(Definition {
                            domain: "utterance_lineage",
                            meeting: meeting.clone(),
                            old,
                            lineage: None,
                        })?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
pub(super) struct FixedData<'p, 's> {
    ids: &'p RestoreIds<'s>,
}
#[cfg(any(test, feature = "test-support"))]
impl<'p, 's> FixedData<'p, 's> {
    pub(super) fn new(
        ids: &'p RestoreIds<'s>,
        _parent: &Path,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        ids.source().verify_validation_database(cancelled)?;
        Ok(Self { ids })
    }
}
