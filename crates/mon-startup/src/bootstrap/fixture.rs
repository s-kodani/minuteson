use super::*;

pub const CONFIG_NAME: &str = NAME;

impl Bootstrap {
    pub fn config_for_test(&self) -> &Path {
        &self.config
    }

    pub fn models_root_for_test(&self) -> &Path {
        &self.models_root
    }

    pub fn current_root_for_test(&self) -> PathBuf {
        self.state
            .lock()
            .unwrap()
            .loaded
            .as_ref()
            .unwrap()
            .record
            .current
            .path
            .clone()
    }

    pub fn activation_id_for_test(&self) -> String {
        self.state
            .lock()
            .unwrap()
            .loaded
            .as_ref()
            .unwrap()
            .record
            .activation
            .as_ref()
            .unwrap()
            .pending
            .operation_id
            .clone()
    }

    pub fn replace_current_root_for_test(&self, target: &Path) -> Result<(), String> {
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        let mut record = state
            .loaded
            .as_ref()
            .ok_or("missing bootstrap record")?
            .record
            .clone();
        record.current = Root::inspect(target)?;
        self.write(&mut state, record)
    }
}

pub fn saved_move_selection(config: &Path) -> Result<(PathBuf, Option<String>), String> {
    let bytes = std::fs::read(config.join(NAME)).map_err(|e| e.to_string())?;
    let document: Document = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let record = document.record;
    let operation = record
        .activation
        .map(|a| a.pending.operation_id)
        .or_else(|| record.pending_move.map(|pending| pending.operation_id));
    Ok((record.current.path, operation))
}
