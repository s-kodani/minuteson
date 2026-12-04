//! In-process playback sessions. File handles stay bounded and are not a
//! recording or inference permit.
pub use mon_media::playback::*;

use crate::storage::meeting_access::MeetingWork;
use mon_media::audio::PREVIEW_FRAMES;
use serde::Serialize;
use std::mem::size_of;
use std::sync::Mutex;
use uuid::Uuid;

pub mod preparation;
pub use preparation::PlaybackPreparations;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackInfo {
    pub token: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub total_frames: u64,
    pub start_us: i64,
    pub end_us: i64,
    pub track_kind: String,
    pub alignment: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_ranges: Vec<PlaybackMissingRange>,
}

struct Playback {
    info: PlaybackInfo,
    audio: PreparedPlayback,
    _meeting_owner: Option<MeetingWork>,
}

enum PreparedPlayback {
    Track(PreparedAudio),
    Meeting(MeetingAudio),
    Interval(MeetingIntervalAudio),
}

impl PreparedPlayback {
    fn read_pcm(&mut self, offset: u64, frames: u64) -> Result<Vec<u8>, String> {
        match self {
            Self::Track(audio) => audio.read_pcm(offset, frames),
            Self::Meeting(audio) => audio.read_pcm(offset, frames),
            Self::Interval(audio) => audio.read_pcm(offset, frames),
        }
    }
}

#[derive(Default)]
pub struct PlaybackStore(Mutex<Vec<Playback>>);

impl PlaybackStore {
    pub fn insert(&self, audio: PreparedAudio) -> Result<PlaybackInfo, String> {
        let info = PlaybackInfo {
            token: Uuid::new_v4().to_string(),
            sample_rate: audio.sample_rate,
            channels: audio.channels,
            total_frames: audio.total_frames(),
            start_us: audio.start_us,
            end_us: audio.end_us,
            track_kind: audio.track_kind.clone(),
            alignment: audio.alignment.clone(),
            missing_ranges: vec![],
        };
        self.insert_prepared(info, PreparedPlayback::Track(audio))
    }

    pub fn insert_meeting(&self, audio: MeetingAudio) -> Result<PlaybackInfo, String> {
        let info = PlaybackInfo {
            token: Uuid::new_v4().to_string(),
            sample_rate: audio.sample_rate,
            channels: 1,
            total_frames: audio.total_frames,
            start_us: 0,
            end_us: audio.end_us,
            track_kind: "mixed".into(),
            // Mixing/resampling is not evidence of physically synchronized capture.
            alignment: "unverified".into(),
            missing_ranges: audio.missing_ranges.clone(),
        };
        self.insert_prepared(info, PreparedPlayback::Meeting(audio))
    }

    pub fn insert_interval(&self, audio: MeetingIntervalAudio) -> Result<PlaybackInfo, String> {
        let info = PlaybackInfo {
            token: Uuid::new_v4().to_string(),
            sample_rate: audio.sample_rate,
            channels: 1,
            total_frames: audio.total_frames,
            start_us: audio.start_us,
            end_us: audio.end_us,
            track_kind: "mixed".into(),
            alignment: "unverified".into(),
            missing_ranges: audio.missing_ranges.clone(),
        };
        self.insert_prepared(info, PreparedPlayback::Interval(audio))
    }

    fn insert_prepared(
        &self,
        info: PlaybackInfo,
        audio: PreparedPlayback,
    ) -> Result<PlaybackInfo, String> {
        let mut sessions = self.0.lock().map_err(|_| "再生ロックを取得できません")?;
        // Bound retained file handles even if a frontend goes away mid-request.
        if sessions.len() >= 4 {
            sessions.remove(0);
        }
        sessions.push(Playback {
            info: info.clone(),
            audio,
            _meeting_owner: None,
        });
        Ok(info)
    }

    pub fn own_meeting(
        &self,
        info: PlaybackInfo,
        owner: MeetingWork,
    ) -> Result<PlaybackInfo, String> {
        let mut sessions = self.0.lock().map_err(|_| "再生ロックを取得できません")?;
        let session = sessions
            .iter_mut()
            .find(|s| s.info.token == info.token)
            .ok_or("音声の所有が変更されました")?;
        session._meeting_owner = Some(owner);
        Ok(info)
    }

    pub fn close(&self, token: &str) -> Result<(), String> {
        self.0
            .lock()
            .map_err(|_| "再生ロックを取得できません")?
            .retain(|session| session.info.token != token);
        Ok(())
    }

    pub fn read(&self, token: &str, offset_frames: u64) -> Result<Vec<u8>, String> {
        let mut sessions = self.0.lock().map_err(|_| "再生ロックを取得できません")?;
        let session = sessions
            .iter_mut()
            .find(|session| session.info.token == token)
            .ok_or("再生セッションがありません。発言を選び直してください")?;
        if offset_frames >= session.info.total_frames {
            return Err("再生位置が範囲外です".into());
        }
        let mut frames = PREVIEW_FRAMES.min(session.info.total_frames - offset_frames);
        if let PreparedPlayback::Meeting(audio) = &session.audio {
            frames = audio.readable_frames(offset_frames, frames)?;
        }
        if let PreparedPlayback::Interval(audio) = &session.audio {
            frames = audio.readable_frames(offset_frames, frames)?;
        }
        let pcm = session.audio.read_pcm(offset_frames, frames)?;
        encode_playback_packet(
            session.info.sample_rate,
            session.info.channels,
            frames,
            &pcm,
        )
    }
}

// IPC はサンプルレート・チャネル数・フレーム数を u32 LE で並べ、
// 12 バイトのヘッダーの直後にチャネル順の f32 LE を連続して格納する。
pub fn encode_playback_packet(
    sample_rate: u32,
    channels: u32,
    frames: u64,
    pcm: &[u8],
) -> Result<Vec<u8>, String> {
    const SAMPLE_BYTES: usize = size_of::<f32>();
    if !(8_000..=384_000).contains(&sample_rate)
        || !(1..=8).contains(&channels)
        || !(1..=PREVIEW_FRAMES).contains(&frames)
    {
        return Err("音声パケットの形式が不正です".into());
    }
    let stride = channels as usize * SAMPLE_BYTES;
    if pcm.len() != frames as usize * stride {
        return Err("音声パケットの形式が不正です".into());
    }

    let mut packet = Vec::with_capacity(12 + pcm.len());
    packet.extend_from_slice(&sample_rate.to_le_bytes());
    packet.extend_from_slice(&channels.to_le_bytes());
    packet.extend_from_slice(&(frames as u32).to_le_bytes());
    if channels == 1 {
        packet.extend_from_slice(pcm);
    } else {
        for channel in 0..channels as usize {
            let start = channel * SAMPLE_BYTES;
            for frame in pcm.chunks_exact(stride) {
                packet.extend_from_slice(&frame[start..start + SAMPLE_BYTES]);
            }
        }
    }
    Ok(packet)
}
