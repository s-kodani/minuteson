use super::*;
use mon_core::observation::{measurements, Scope};
use mon_media::audio::{flac, reuse, VerifiedAudio};
use mon_native::file_verification::verification;
use mon_storage::storage::imports::ImportError;
use std::path::PathBuf;

fn never() -> bool {
    false
}

/// 1秒の48 kHz・ステレオ・16ビットのWAV（コピーが複数回の読取りになる大きさ）。
fn wav_source() -> Vec<u8> {
    let data: Vec<u8> = (0..96_000_u32)
        .flat_map(|i| ((i % 200) as i16 * 100).to_le_bytes())
        .collect();
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((data.len() as u32 + 36).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    for value in [16_u32, 0x0002_0001, 48_000, 192_000, 0x0010_0004] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(b"data");
    bytes.extend((data.len() as u32).to_le_bytes());
    bytes.extend(data);
    bytes
}

fn flac_source() -> Vec<u8> {
    let root = tempfile::tempdir().unwrap();
    let samples: Vec<u8> = (0..20_000)
        .flat_map(|i| ((i % 100) as f32 / 128.).to_le_bytes())
        .collect();
    let caf = mon_media::test_support::caf_fixture(48_000, 1, 3, 32, 4, &samples);
    let source = root.path().join("source.caf");
    std::fs::write(&source, &caf).unwrap();
    let mut audio = VerifiedAudio::open(
        File::open(&source).unwrap(),
        caf.len() as u64,
        &mon_core::hash::sha256_hex(&caf),
    )
    .unwrap();
    let path = root.path().join("source.flac");
    flac::write_segment(&mut audio, 0, 20_000, &path, &never, &|_| {}).unwrap();
    std::fs::read(path).unwrap()
}

struct Fixture {
    root: tempfile::TempDir,
    storage: Storage,
    helper: Fingerprint,
    input: PathBuf,
}

/// 携帯形式の取り込みは補助プログラムを起動しないので、実体はどのファイルでもよい。
fn fixture(name: &str, bytes: &[u8]) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let input = base.join(name);
    std::fs::write(&input, bytes).unwrap();
    let helper = base.join("helper");
    std::fs::write(&helper, b"helper").unwrap();
    Fixture {
        storage: Storage::open(base.join("data")).unwrap(),
        helper: Fingerprint::capture(&helper, &never).unwrap(),
        input,
        root,
    }
}

impl Fixture {
    fn select(&self) -> SelectedAudio {
        inspect(
            &self.input,
            &self.helper,
            self.storage.import_scratch().unwrap(),
            &never,
        )
        .unwrap()
    }

    fn import(
        &self,
        selected: SelectedAudio,
        progress: &impl Fn(&str, u64),
    ) -> Result<ImportSnapshot, ImportError> {
        import_configured(
            &self.storage,
            selected,
            &self.helper,
            "取り込み会議",
            "operation",
            &ImportOptions::default(),
            &never,
            progress,
        )
    }

    fn files(&self, directory: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                self.files(&path, found);
            } else {
                found.push(path);
            }
        }
    }

    /// 保存先の会議領域に残ったファイル。
    fn meeting_files(&self) -> Vec<PathBuf> {
        let meetings = self.root.path().join("data").join("meetings");
        let mut found = Vec::new();
        if meetings.exists() {
            self.files(&meetings, &mut found);
        }
        found
    }
}

#[test]
fn a_normal_import_hashes_the_source_and_the_saved_wav_once() {
    for (name, bytes) in [
        ("input.wav", wav_source()),
        (
            "input.mp3",
            mon_media::test_support::mp3_frames().repeat(40),
        ),
        ("input.flac", flac_source()),
    ] {
        let fixture = fixture(name, &bytes);
        let source = bytes.len() as u64;
        // FLACの復号は全フレームを検査し、その読取りを数える（照合ではない）。
        let decoder_reads = {
            let _observed = Scope::enter("import", |_| {});
            mon_media::import::decode(&fixture.input, None, &never, || {
                Err("携帯形式ではありません".into())
            })
            .unwrap();
            measurements().0
        };
        // ハッシュの読取りは3か所のカウンターに現れる。
        let hashes = verification::Scope::enter(true).unwrap();
        let verified = reuse::Scope::enter().unwrap();
        let observed = Scope::enter("import", |_| {});

        let selected = fixture.select();
        assert_eq!(verification::physical_hash_bytes(), source, "{name}");
        let saved = fixture.import(selected, &|_, _| {}).unwrap();

        let hashed = verification::physical_hash_bytes();
        assert_eq!(verified.counts(), (0, 0), "{name}: 検証付きの読取り");
        // 選択と変換の復号のほかに、整理と正式音声の読取りがない。
        assert_eq!(measurements().0, 2 * decoder_reads, "{name}");
        drop((hashes, verified, observed));
        assert_eq!(saved.state, "ready", "{name}");
        let wav = fixture
            .storage
            .verify_canonical_audio(&saved.meeting_id, &never)
            .unwrap()
            .tracks[0]
            .chunks[0]
            .size as u64;
        let files = fixture.meeting_files();
        let manifest = files
            .iter()
            .find(|path| path.ends_with("manifest.json"))
            .unwrap()
            .metadata()
            .unwrap()
            .len();
        // 管理コピーは照合せず、公開後に削除する。manifestは確定の前後で2回照合する。
        assert_eq!(hashed, source + wav + 2 * manifest, "{name}");
        assert!(
            !files
                .iter()
                .any(|path| path.file_stem().is_some_and(|stem| stem == "original")),
            "{name}: {files:?}"
        );
        assert_eq!(std::fs::read(&fixture.input).unwrap(), bytes, "{name}");
    }
}

#[test]
fn a_source_changed_after_the_selection_is_not_saved() {
    use std::cell::Cell;
    let original = wav_source();
    let mut changed = original.clone();
    *changed.last_mut().unwrap() ^= 0x40;
    let mut appended = original.clone();
    appended.extend([0; 4]);
    for (change, expected) in [
        ("replaced", &original),
        ("appended", &appended),
        ("rewritten", &changed),
        ("changed while copying", &changed),
    ] {
        let fixture = fixture("input.wav", &original);
        let selected = fixture.select();
        // Keep a rewrite outside the clock tick of the original write.
        std::thread::sleep(std::time::Duration::from_millis(50));
        let rewrite = || std::fs::write(&fixture.input, expected).unwrap();
        match change {
            "replaced" => {
                // 中身・サイズ・更新日時が同じ別のファイルに差し替える。
                let other = fixture.input.with_extension("other");
                std::fs::write(&other, expected).unwrap();
                let modified = std::fs::metadata(&fixture.input)
                    .unwrap()
                    .modified()
                    .unwrap();
                File::options()
                    .write(true)
                    .open(&other)
                    .unwrap()
                    .set_modified(modified)
                    .unwrap();
                std::fs::rename(&other, &fixture.input).unwrap();
            }
            "appended" | "rewritten" => rewrite(),
            _ => {}
        }
        let copying = Cell::new(change == "changed while copying");
        let result = fixture.import(selected, &|phase, _| {
            if phase == "copying" && copying.replace(false) {
                rewrite();
            }
        });

        let error = if change == "changed while copying" {
            "コピー中に元音声が変更されました"
        } else {
            "選んだ後に元音声が変更または移動されました"
        };
        assert_eq!(result, Err(ImportError::Failed(error.into())), "{change}");
        assert_eq!(fixture.meeting_files(), Vec::<PathBuf>::new(), "{change}");
        assert_eq!(
            &std::fs::read(&fixture.input).unwrap(),
            expected,
            "{change}"
        );
    }
}
