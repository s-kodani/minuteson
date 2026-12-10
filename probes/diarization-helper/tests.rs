use super::*;
use std::path::Path;

struct Directory(PathBuf);
impl Directory {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "mon-diarization-helper-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A canonical WAV; `rf64` uses the 64-bit header of long recordings.
fn wave_bytes(samples: &[i16], rf64: bool) -> Vec<u8> {
    let data = samples.len() as u64 * 2;
    let mut out = Vec::new();
    out.extend_from_slice(if rf64 { b"RF64" } else { b"RIFF" });
    let root = if rf64 { u32::MAX } else { data as u32 + 36 };
    out.extend_from_slice(&root.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    if rf64 {
        out.extend_from_slice(b"ds64");
        out.extend_from_slice(&28_u32.to_le_bytes());
        out.extend_from_slice(&(data + 72).to_le_bytes());
        out.extend_from_slice(&data.to_le_bytes());
        out.extend_from_slice(&(data / 2).to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
    }
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    for half in [1_u16, 1] {
        out.extend_from_slice(&half.to_le_bytes());
    }
    out.extend_from_slice(&16_000_u32.to_le_bytes());
    out.extend_from_slice(&32_000_u32.to_le_bytes());
    for half in [2_u16, 16] {
        out.extend_from_slice(&half.to_le_bytes());
    }
    out.extend_from_slice(b"data");
    let length = if rf64 { u32::MAX } else { data as u32 };
    out.extend_from_slice(&length.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn arguments(values: &[(&str, &str)]) -> Vec<OsString> {
    values
        .iter()
        .flat_map(|(name, value)| [OsString::from(name), OsString::from(value)])
        .collect()
}

#[test]
fn only_the_five_fixed_arguments_with_absolute_paths_are_accepted() {
    let root = std::env::temp_dir();
    let path = root.join("file");
    let path = path.to_str().unwrap();
    let valid = [
        ("--protocol-version", "1"),
        ("--library", path),
        ("--model", path),
        ("--wave", path),
        ("--device", "gpu"),
    ];
    assert!(request(&arguments(&valid)).unwrap().gpu);
    let mut cpu = valid;
    cpu[4].1 = "cpu";
    assert!(!request(&arguments(&cpu)).unwrap().gpu);
    for (index, value) in [(0, "2"), (1, "relative"), (2, ""), (4, "vulkan:0")] {
        let mut invalid = valid;
        invalid[index].1 = value;
        assert!(request(&arguments(&invalid)).is_err(), "{index}={value}");
    }
    let mut duplicate = valid;
    duplicate[3].0 = "--model";
    assert!(request(&arguments(&duplicate)).is_err());
    assert!(request(&arguments(&valid[..4])).is_err());
}

#[test]
fn riff_and_rf64_audio_is_read_in_pieces_and_other_files_are_rejected() {
    let directory = Directory::new("wave");
    let path = directory.0.join("input.wav");
    for rf64 in [false, true] {
        std::fs::write(&path, wave_bytes(&[0, 16384, -32768, 32767, 8192], rf64)).unwrap();
        let mut audio = wave::Audio::open(&path).unwrap();
        assert_eq!(audio.seconds(), 5.0 / 16000.0);
        assert_eq!(audio.read(2).unwrap().unwrap(), [0.0, 0.5]);
        assert_eq!(audio.read(2).unwrap().unwrap(), [-1.0, 32767.0 / 32768.0]);
        assert_eq!(audio.read(2).unwrap().unwrap(), [0.25]);
        assert_eq!(audio.read(2).unwrap(), None);
    }
    let valid = wave_bytes(&[1, 2, 3], false);
    let mut stereo = valid.clone();
    stereo[22] = 2;
    let mut rate = valid.clone();
    rate[24..28].copy_from_slice(&48_000_u32.to_le_bytes());
    for invalid in [stereo, rate, valid[..47].to_vec(), valid[..20].to_vec()] {
        std::fs::write(&path, invalid).unwrap();
        assert!(wave::Audio::open(&path).is_err());
    }
}

#[test]
fn segments_become_the_command_line_rttm() {
    let segment = |start, end, speaker| Segment {
        start,
        end,
        speaker,
    };
    assert_eq!(
        rttm(&[segment(0.0, 1.25, 1), segment(1.2, 3.0, 2)]).unwrap(),
        "SPEAKER mon 1 0.000 1.250 <NA> <NA> speaker_1 <NA> <NA>\n\
         SPEAKER mon 1 1.200 1.800 <NA> <NA> speaker_2 <NA> <NA>\n"
    );
    assert_eq!(rttm(&[]).unwrap(), "");
    for invalid in [
        segment(-0.1, 1.0, 1),
        segment(1.0, 1.0, 1),
        segment(0.0, f64::NAN, 1),
        segment(0.0, 1.0, 0),
    ] {
        assert!(rttm(&[invalid]).is_err());
    }
}

#[test]
fn progress_is_the_labeled_share_of_the_audio() {
    assert_eq!(progress(0.0, 100.0), 0);
    assert_eq!(progress(12.5, 100.0), 1250);
    assert_eq!(progress(101.0, 100.0), 10000);
    assert_eq!(progress(1.0, 0.0), 0);
    assert_eq!(progress(0.0, 0.0), 0);
}

/// Runs the built helper against `fake_nemo.rs`, which checks every value that
/// crosses the C ABI.
#[test]
#[ignore = "needs MON_DIARIZATION_HELPER and MON_NEMO_FAKE_LIBRARY from check.sh"]
fn helper_calls_the_c_api_and_prints_rttm_and_progress() {
    let variable = |name| PathBuf::from(std::env::var_os(name).expect(name));
    let helper = variable("MON_DIARIZATION_HELPER");
    let library = variable("MON_NEMO_FAKE_LIBRARY");
    let directory = Directory::new("native");
    // 25 seconds: three pieces of at most ten seconds.
    let wave = directory.0.join("input.wav");
    std::fs::write(&wave, wave_bytes(&vec![0; 25 * 16_000], false)).unwrap();
    let run = |model: &Path, device: &str| {
        std::process::Command::new(&helper)
            .args(["--protocol-version", "1", "--library"])
            .arg(&library)
            .arg("--model")
            .arg(model)
            .arg("--wave")
            .arg(&wave)
            .args(["--device", device])
            .output()
            .unwrap()
    };
    // The fake accepts only this non-ASCII file name, handed over as UTF-8.
    let model = directory.0.join("モデル-é.gguf");
    std::fs::write(&model, b"fake").unwrap();
    for device in ["gpu", "cpu"] {
        let output = run(&model, device);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "SPEAKER mon 1 0.000 1.500 <NA> <NA> speaker_1 <NA> <NA>\n\
             SPEAKER mon 1 2.000 0.500 <NA> <NA> speaker_2 <NA> <NA>\n"
        );
        let progress: Vec<_> = stderr
            .lines()
            .filter(|line| line.starts_with("progress "))
            .collect();
        assert_eq!(
            progress,
            ["progress 40.00%", "progress 80.00%", "progress 100.00%"]
        );
    }
    let missing = directory.0.join("no-gpu.gguf");
    std::fs::write(&missing, b"fake").unwrap();
    let output = run(&missing, "gpu");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("model load failed with status 3: no matching GPU device found"));
}
