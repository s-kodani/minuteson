//! Portable shape of local deletion proofs. These values are never standalone
//! authority: OS adapters must compare them to still-owned native handles.
use serde::{Deserialize, Serialize};

/// 呼び出し側で検証した同じパスについて、保存済み証拠と現在の実体を照合する。
pub fn matches_persistent_identity<T: Eq>(
    saved: (u64, u64, T),
    current: (u64, u64, T),
    device_number_may_change: bool,
) -> bool {
    saved.1 == current.1
        && saved.2 == current.2
        && (device_number_may_change || saved.0 == current.0)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Identity {
    pub device: u64,
    pub inode: u64,
    pub birth_seconds: u64,
    pub birth_nanos: u32,
    pub mode: u32,
}
impl Identity {
    pub fn registered(&self) -> Result<(u64, u64, u64), String> {
        Ok((
            self.device,
            self.inode,
            self.birth_seconds
                .checked_mul(1_000_000_000)
                .and_then(|n| n.checked_add(self.birth_nanos.into()))
                .ok_or("実体の時刻が範囲外です")?,
        ))
    }
    pub fn validate(&self, directory: bool) -> Result<(), String> {
        if self.birth_nanos >= 1_000_000_000
            || self.mode & 0o170000 != if directory { 0o040000 } else { 0o100000 }
        {
            return Err("管理対象の実体記録の形式が不正です".into());
        }
        Ok(())
    }
    pub fn same_persistent(&self, other: &Self) -> bool {
        matches_persistent_identity(
            (
                self.device,
                self.inode,
                (self.birth_seconds, self.birth_nanos),
            ),
            (
                other.device,
                other.inode,
                (other.birth_seconds, other.birth_nanos),
            ),
            true,
        ) && self.mode == other.mode
    }
}

/// A field of an earlier record format that no version reads or writes any
/// more (the file change time: Unix ctime, NTFS ChangeTime).
///
/// A struct that rejects unknown fields names the retired field with this type
/// plus `#[serde(default, skip_serializing)]`: an old record that still has the
/// field is read and the value dropped, a record written now does not contain
/// it, and any other unknown field is still rejected. Two values of this type
/// are always equal, so the retired field never takes part in a comparison.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetiredField;
impl<'de> Deserialize<'de> for RetiredField {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        serde::de::IgnoredAny::deserialize(deserializer)?;
        Ok(Self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Proof {
    pub identity: Identity,
    pub size: u64,
    pub links: u64,
    pub modified_seconds: i64,
    pub modified_nanos: i64,
    #[serde(default, rename = "changeSeconds", skip_serializing)]
    retired_change_seconds: RetiredField,
    #[serde(default, rename = "changeNanos", skip_serializing)]
    retired_change_nanos: RetiredField,
}
impl Proof {
    pub fn new(
        identity: Identity,
        size: u64,
        links: u64,
        modified_seconds: i64,
        modified_nanos: i64,
    ) -> Self {
        Self {
            identity,
            size,
            links,
            modified_seconds,
            modified_nanos,
            retired_change_seconds: RetiredField,
            retired_change_nanos: RetiredField,
        }
    }
    pub fn directory_scope(&self) -> Self {
        Self::new(self.identity.clone(), 0, 1, 0, 0)
    }
    pub fn matches_after_rename(&self, original: &Self) -> bool {
        self.identity == original.identity
            && self.size == original.size
            && self.links == original.links
            && self.modified_seconds == original.modified_seconds
            && self.modified_nanos == original.modified_nanos
    }
    pub fn validate(&self, directory: bool) -> Result<(), String> {
        self.identity.validate(directory)?;
        if self.links == 0
            || (!directory && self.links != 1)
            || self.size > i64::MAX as u64
            || !(0..1_000_000_000).contains(&self.modified_nanos)
        {
            return Err("管理対象の変更・容量・リンク記録が不正です".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persistent_identity_accepts_only_device_number_changes_when_allowed() {
        let saved = (1, 2, 3);
        for allow in [false, true] {
            assert!(matches_persistent_identity(saved, saved, allow));
            assert_eq!(matches_persistent_identity(saved, (4, 2, 3), allow), allow);
            assert!(!matches_persistent_identity(saved, (1, 4, 3), allow));
            assert!(!matches_persistent_identity(saved, (4, 2, 5), allow));
        }
    }
    fn proof() -> Proof {
        Proof::new(
            Identity {
                device: 1,
                inode: 2,
                birth_seconds: 3,
                birth_nanos: 4,
                mode: 0o100600,
            },
            5,
            1,
            6,
            7,
        )
    }
    #[test]
    fn proof_shape_and_rename_contract_remain_compatible() {
        let expected = r#"{"identity":{"device":1,"inode":2,"birthSeconds":3,"birthNanos":4,"mode":33152},"size":5,"links":1,"modifiedSeconds":6,"modifiedNanos":7}"#;
        let original = proof();
        assert_eq!(serde_json::to_string(&original).unwrap(), expected);
        assert_eq!(serde_json::from_str::<Proof>(expected).unwrap(), original);
        let mut renamed = original.clone();
        assert!(renamed.matches_after_rename(&original));
        renamed.identity.inode += 1;
        assert!(!renamed.matches_after_rename(&original));
    }
    #[test]
    fn a_record_written_with_the_retired_change_time_is_read_and_rewritten_without_it() {
        let old = r#"{"identity":{"device":1,"inode":2,"birthSeconds":3,"birthNanos":4,"mode":33152},"size":5,"links":1,"modifiedSeconds":6,"modifiedNanos":7,"changeSeconds":8,"changeNanos":9}"#;
        let read = serde_json::from_str::<Proof>(old).unwrap();
        // The retired values take no part in comparisons.
        assert_eq!(read, proof());
        let rewritten = serde_json::to_string(&read).unwrap();
        assert!(!rewritten.contains("change"), "{rewritten}");
        assert_eq!(serde_json::from_str::<Proof>(&rewritten).unwrap(), read);
        // Only the retired names are tolerated; any other unknown field is not.
        let unknown = old.replace("changeNanos", "changedAt");
        assert!(serde_json::from_str::<Proof>(&unknown).is_err());
    }
    #[test]
    fn malformed_or_shared_file_proofs_are_rejected() {
        let mut p = proof();
        p.validate(false).unwrap();
        p.links = 2;
        assert!(p.validate(false).is_err());
        let mut p = proof();
        p.modified_nanos = 1_000_000_000;
        assert!(p.validate(false).is_err());
        assert!(proof().validate(true).is_err());
        let directory = Proof {
            identity: Identity {
                mode: 0o040700,
                ..proof().identity
            },
            ..proof()
        };
        directory.directory_scope().validate(true).unwrap();
    }
}
