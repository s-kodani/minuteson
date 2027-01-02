//! Reuse saved evidence without changing text, timing or detector output.
use super::*;
use rusqlite::Transaction;
use std::collections::BTreeSet;

// A cleared assignment has no speaker row, so preserve its lineage explicitly.
pub(super) fn manual_lineages(
    tx: &Transaction<'_>,
    analysis: &str,
) -> Result<BTreeSet<String>, String> {
    let config: String = tx
        .query_row(
            "SELECT config_json FROM analysis_revisions WHERE id=?1",
            [analysis],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    let config: serde_json::Value = serde_json::from_str(&config).map_err(|e| e.to_string())?;
    let mut manual: BTreeSet<String> = config
        .get("manualAssignmentLineages")
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let mut query = tx.prepare(
        "SELECT DISTINCT u.lineage_id FROM utterances u
         JOIN utterance_speakers s ON s.utterance_id=u.id AND s.analysis_revision_id=u.analysis_revision_id
         WHERE u.analysis_revision_id=?1 AND s.assignment_source='manual'
         UNION SELECT u.lineage_id FROM diarization_manual_assignments d
         JOIN utterances u ON u.id=d.utterance_id AND u.analysis_revision_id=d.analysis_id
         WHERE d.analysis_id=?1"
    ).map_err(|e| e.to_string())?;
    for lineage in query
        .query_map([analysis], |row| row.get(0))
        .map_err(|e| e.to_string())?
    {
        manual.insert(lineage.map_err(|e| e.to_string())?);
    }
    let draft: Option<String> = tx.query_row(
        "SELECT payload_json FROM working_drafts WHERE base_analysis_id=?1 AND target_kind='transcript'",
        [analysis], |row| row.get(0),
    ).optional().map_err(|e| e.to_string())?;
    if let Some(draft) = draft {
        let payload: TranscriptDraftPayload =
            serde_json::from_str(&draft).map_err(|e| e.to_string())?;
        let mut assignments = tx.prepare(
            "SELECT u.id,u.lineage_id,s.speaker_id FROM utterances u LEFT JOIN utterance_speakers s
             ON s.utterance_id=u.id AND s.analysis_revision_id=u.analysis_revision_id
             WHERE u.analysis_revision_id=?1 ORDER BY u.id,s.speaker_id"
        ).map_err(|e| e.to_string())?;
        let mut rows = assignments.query([analysis]).map_err(|e| e.to_string())?;
        let mut by_utterance = std::collections::BTreeMap::<String, (String, Vec<String>)>::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let id: String = row.get(0).map_err(|e| e.to_string())?;
            let lineage: String = row.get(1).map_err(|e| e.to_string())?;
            let speaker: Option<String> = row.get(2).map_err(|e| e.to_string())?;
            let (_, speakers) = by_utterance
                .entry(id)
                .or_insert_with(|| (lineage, Vec::new()));
            speakers.extend(speaker);
        }
        let edits: std::collections::BTreeMap<_, _> = payload
            .utterances
            .iter()
            .map(|edit| (edit.utterance_id.as_str(), &edit.speaker_ids))
            .collect();
        for (id, (lineage, speakers)) in by_utterance {
            let mut effective = edits
                .get(id.as_str())
                .map_or_else(|| speakers.clone(), |ids| (*ids).clone());
            effective.sort();
            if super::drafts::merged_assignments(&payload, &effective) != speakers {
                manual.insert(lineage);
            }
        }
        manual.extend(
            payload
                .utterance_splits
                .into_iter()
                .flat_map(|split| split.parts.into_iter().map(|part| part.id)),
        );
    }
    Ok(manual)
}
