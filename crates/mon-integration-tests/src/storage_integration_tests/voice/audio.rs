use super::*;
use mon_storage::storage::voice::audio::relative;
use mon_storage::test_support::never_cancelled as NEVER;

#[test]
fn registered_audio_survives_source_loss_reopen_and_person_rename() {
    let (root, s, m, speaker) = fixture();
    let person = register(&s, &m, &speaker);
    let p = s.voice_people().unwrap().remove(0);
    let sample = p.samples[0].id.clone();
    assert_eq!(p.samples[0].audio_storage_state, "ready");
    let path = relative(&person, &sample).unwrap();
    assert!(s.root().join(&path).is_file());
    mark_sources_missing(&s);
    s.manage_voice_person(&person, p.version, Some("新しい名前".into()), None)
        .unwrap();
    drop(s);
    let s = Storage::open(root.path().into()).unwrap();
    assert!(!s.voice_people().unwrap()[0].samples[0].source_available);
    let mut audio = s
        .prepare_voice_sample_audio_cancellable(&sample, &NEVER)
        .unwrap();
    assert_eq!(audio.total_frames(), 16000);
    assert!(!audio.read_pcm(0, 16000).unwrap().is_empty());
    assert!(s.root().join(path).exists());
}
#[test]
fn incomplete_install_is_recovered_and_deleting_sample_removes_its_file() {
    let (_root, s, m, speaker) = fixture();
    let person = register(&s, &m, &speaker);
    let orphan = Uuid::new_v4().to_string();
    let clip = stage_voice_clip(&s, &person, &orphan, &m).unwrap();
    assert!(s.root().join(&clip).exists());
    recover_voice_audio(&s).unwrap();
    assert!(!s.root().join(&clip).exists());
    s.retry_voice_audio_cleanup().unwrap();
    let p = s.voice_people().unwrap().remove(0);
    let sample = &p.samples[0].id;
    let path = s.root().join(relative(&person, sample).unwrap());
    assert!(
        !s.manage_voice_person(&person, p.version, None, Some(sample.clone()))
            .unwrap()
            .audio_cleanup_pending
    );
    assert!(!path.exists());
    assert!(s.voice_people().unwrap()[0].samples.is_empty());
}
#[test]
fn corrupt_owned_audio_is_rejected_and_source_missing_preserves_features() {
    let (_root, s, m, speaker) = fixture();
    let person = register(&s, &m, &speaker);
    let id = s.voice_people().unwrap()[0].samples[0].id.clone();
    let path = s.root().join(relative(&person, &id).unwrap());
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[44] ^= 1;
    std::fs::write(path, bytes).unwrap();
    assert!(s
        .prepare_voice_sample_audio_cancellable(&id, &NEVER)
        .is_err());
    assert!(s.reserve_meeting_deletion(&m).is_err());
    let (_root, s, _, _) = fixture();
    seed_person(&s, "deleted-meeting");
    s.retry_voice_audio_cleanup().unwrap();
    let sample = s.voice_people().unwrap().remove(0).samples.remove(0);
    assert_eq!(sample.audio_storage_state, "unavailable");
    assert!(!sample.audio_available);
}
