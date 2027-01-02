use super::*;

pub const CONFIG_NAME: &str = NAME;

impl Bootstrap {
    pub fn models_root_for_test(&self) -> &Path {
        &self.models_root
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
