//! Explicit application scope; never infer a target from a name or reused PID.
use serde::{Deserialize, Serialize};
use std::path::Path;

pub(crate) use mon_recording::capture_scope::{ApplicationIdentity, CaptureScope};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Application {
    pub(crate) pid: i32,
    pub(crate) bundle_identifier: String,
    pub(crate) launch_time_us: i64,
    pub(crate) name: String,
}
impl Application {
    fn identity(&self) -> ApplicationIdentity {
        ApplicationIdentity {
            pid: self.pid,
            bundle_identifier: self.bundle_identifier.clone(),
            launch_time_us: self.launch_time_us,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Applications {
    pub(crate) schema_version: u8,
    pub(crate) system_permission: String,
    pub(crate) applications: Vec<Application>,
}
impl Applications {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.is_empty() || bytes.len() > 256 * 1024 {
            return Err("アプリ一覧の応答が不正です".into());
        }
        let result: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if result.schema_version != 1
            || result.applications.len() > 128
            || !matches!(
                result.system_permission.as_str(),
                "authorized" | "permissionRequired" | "unknown"
            )
        {
            return Err("アプリ一覧の形式が不正です".into());
        }
        let mut ids = std::collections::HashSet::new();
        for app in &result.applications {
            app.identity().validate()?;
            if app.name.trim().is_empty() || app.name.len() > 1024 || !ids.insert(app.pid) {
                return Err("アプリ一覧の識別情報が不正です".into());
            }
        }
        Ok(result)
    }
    pub(crate) fn require(&self, identity: &ApplicationIdentity) -> Result<(), String> {
        identity.validate()?;
        if self
            .applications
            .iter()
            .filter(|a| a.identity() == *identity)
            .count()
            != 1
        {
            return Err("確認したアプリが終了または再起動しました。明示選択してください。全体取得へは切り替えていません".into());
        }
        Ok(())
    }
}
pub(crate) fn read(binary: &Path) -> Result<Applications, String> {
    Applications::parse(&crate::capture_inputs::read_metadata(
        binary,
        "--list-capture-applications",
    )?)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn catalog() -> serde_json::Value {
        serde_json::json!({"schemaVersion":1,"systemPermission":"unknown","applications":[{"pid":123,"bundleIdentifier":"com.example.browser","launchTimeUs":1791100000000001_i64,"name":"同じ名前"},{"pid":456,"bundleIdentifier":"com.example.other","launchTimeUs":1791100000000002_i64,"name":"同じ名前"}]})
    }
    #[test]
    fn application_scope_never_adopts_a_reused_pid_name_or_global_fallback() {
        let apps = Applications::parse(&serde_json::to_vec(&catalog()).unwrap()).unwrap();
        let identity = apps.applications[0].identity();
        assert!(apps.require(&identity).is_ok());
        for changed in [
            ApplicationIdentity {
                launch_time_us: identity.launch_time_us + 1,
                ..identity.clone()
            },
            ApplicationIdentity {
                bundle_identifier: "other".into(),
                ..identity.clone()
            },
            ApplicationIdentity {
                pid: 456,
                ..identity.clone()
            },
        ] {
            assert!(apps.require(&changed).is_err());
        }
        assert!(CaptureScope {
            mode: "system".into(),
            application: None
        }
        .validate()
        .is_ok());
        assert!(CaptureScope {
            mode: "system".into(),
            application: Some(identity.clone())
        }
        .validate()
        .is_err());
        assert!(CaptureScope {
            mode: "application".into(),
            application: None
        }
        .validate()
        .is_err());
        assert!(CaptureScope {
            mode: "application".into(),
            application: Some(identity)
        }
        .validate()
        .is_ok());
    }
    #[test]
    fn application_metadata_rejects_ambiguous_oversized_or_untrusted_catalogs() {
        for patch in [
            serde_json::json!({"schemaVersion":2}),
            serde_json::json!({"systemPermission":"granted"}),
            serde_json::json!({"unexpected":true}),
        ] {
            let mut v = catalog();
            v.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(Applications::parse(&serde_json::to_vec(&v).unwrap()).is_err());
        }
        let mut v = catalog();
        v["applications"][1]["pid"] = serde_json::json!(123);
        assert!(Applications::parse(&serde_json::to_vec(&v).unwrap()).is_err());
        for patch in [
            serde_json::json!({"pid":0}),
            serde_json::json!({"launchTimeUs":0}),
            serde_json::json!({"launchTimeUs":9007199254740992_i64}),
            serde_json::json!({"bundleIdentifier":"a\nb"}),
            serde_json::json!({"name":""}),
            serde_json::json!({"pid":2147483648_i64}),
        ] {
            let mut v = catalog();
            v["applications"][0]
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(Applications::parse(&serde_json::to_vec(&v).unwrap()).is_err());
        }
        assert!(Applications::parse(&vec![b' '; 256 * 1024 + 1]).is_err());
    }

    #[test]
    fn application_catalog_invokes_only_the_read_only_command_and_rejects_nonzero_exit() {
        use mon_test_worker::Step;
        let temp = tempfile::tempdir().unwrap();
        let mut steps = vec![
            Step::RequireArgs {
                args: vec!["--list-capture-applications".into()],
                code: 1,
            },
            Step::Stdout {
                text: catalog().to_string(),
            },
        ];
        let path = mon_test_worker::install(temp.path(), "catalog-helper", &steps);
        assert_eq!(read(&path).unwrap().applications.len(), 2);
        assert!(crate::capture_inputs::read_metadata(&path, "--output").is_err());
        steps.push(Step::Exit { code: 7 });
        mon_test_worker::set_steps(&path, &steps);
        assert!(read(&path).is_err());
    }
}
