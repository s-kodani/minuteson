use super::*;
use crate::storage::recordings::wav::tests::fixture;
use std::cell::Cell;
use std::fs::FileTimes;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
use windows_sys::Win32::Storage::FileSystem::{
    FileBasicInfo, GetFileInformationByHandleEx, SetFileInformationByHandle, FILE_BASIC_INFO,
    FILE_WRITE_ATTRIBUTES,
};

#[test]
fn change_time_only_is_accepted_during_publication() {
    let (_root, storage, session, base) = fixture(true);
    let path = base.join("recording.wav");
    let original = std::fs::read(&path).unwrap();
    let changed = Cell::new(false);
    storage
        .finalize_available_recording(&session.id, &|| {
            if base.join("canonical-wav.json").exists() && !changed.replace(true) {
                let file = OpenOptions::new()
                    .access_mode(FILE_WRITE_ATTRIBUTES)
                    .open(&path)
                    .unwrap();
                let before = AudioStamp::read(&File::open(&path).unwrap()).unwrap();
                let mut info = FILE_BASIC_INFO::default();
                let size = std::mem::size_of_val(&info) as u32;
                let reader = File::open(&path).unwrap();
                assert_ne!(
                    unsafe {
                        GetFileInformationByHandleEx(
                            reader.as_raw_handle(),
                            FileBasicInfo,
                            (&mut info as *mut FILE_BASIC_INFO).cast(),
                            size,
                        )
                    },
                    0
                );
                let publication = Stamp::read(&reader).unwrap();
                let change = FILE_BASIC_INFO {
                    ChangeTime: info.ChangeTime + 10_000_000,
                    ..Default::default()
                };
                assert_ne!(
                    unsafe {
                        SetFileInformationByHandle(
                            file.as_raw_handle(),
                            FileBasicInfo,
                            (&change as *const FILE_BASIC_INFO).cast(),
                            size,
                        )
                    },
                    0
                );
                drop(file);
                publication.require(&reader).unwrap();
                before.require(&reader).unwrap();
            }
            false
        })
        .unwrap();
    assert!(changed.get());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    storage
        .verify_canonical_audio(&session.meeting_id, &|| false)
        .unwrap();
}

#[test]
fn identical_wav_at_the_same_path_cannot_use_the_original_reservation() {
    let (_root, storage, session, base) = fixture(true);
    let path = base.join("recording.wav");
    let original = std::fs::read(&path).unwrap();
    let stamp = AudioStamp::read(&File::open(&path).unwrap()).unwrap();
    std::fs::rename(&path, base.join("original.wav")).unwrap();
    std::fs::write(&path, &original).unwrap();
    crate::windows_files::set_private(&path).unwrap();
    assert_ne!(
        AudioStamp::read(&File::open(&path).unwrap())
            .unwrap()
            .identity,
        stamp.identity
    );
    let result = storage.finalize_available_recording(&session.id, &|| false);
    assert!(result.is_err());
    assert!(storage.canonical_audio_plan(&session.meeting_id).is_err());
    assert_eq!(std::fs::read(base.join("original.wav")).unwrap(), original);
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn changed_pcm_with_original_size_and_write_time_is_rejected() {
    let (_root, storage, session, base) = fixture(true);
    let path = base.join("recording.wav");
    let stamp = AudioStamp::read(&File::open(&path).unwrap()).unwrap();
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let mut file = OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(SeekFrom::Start(80)).unwrap();
    file.write_all(&[0xff]).unwrap();
    file.sync_all().unwrap();
    file.set_times(FileTimes::new().set_modified(modified))
        .unwrap();
    drop(file);
    stamp.require(&File::open(&path).unwrap()).unwrap();
    let result = storage.finalize_available_recording(&session.id, &|| false);
    assert_eq!(result.unwrap_err(), "録音WAVの確定PCMが変更されています");
    assert!(storage.canonical_audio_plan(&session.meeting_id).is_err());
    assert_eq!(std::fs::read(path).unwrap()[80], 0xff);
}

#[test]
fn publication_blocks_writing_and_replacement_until_the_database_commit() {
    let (_root, storage, session, base) = fixture(true);
    let path = base.join("recording.wav");
    let original = std::fs::read(&path).unwrap();
    let attempted = Cell::new(false);
    storage
        .finalize_available_recording(&session.id, &|| {
            if base.join("canonical-wav.json").exists() && !attempted.replace(true) {
                let error = OpenOptions::new().write(true).open(&path).unwrap_err();
                assert_eq!(error.raw_os_error(), Some(ERROR_SHARING_VIOLATION as i32));
                assert!(std::fs::rename(&path, base.join("replacement.wav")).is_err());
            }
            false
        })
        .unwrap();
    assert!(attempted.get());
    assert_eq!(std::fs::read(path).unwrap(), original);
    storage
        .verify_canonical_audio(&session.meeting_id, &|| false)
        .unwrap();
}
