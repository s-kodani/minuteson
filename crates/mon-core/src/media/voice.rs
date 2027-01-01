//! Bounded, packet-independent speech PCM conversion. Native callers own IO;
//! neither source files nor full decoded recordings are retained here.
use super::resampling::Filter;
use crate::capture::limits;
use std::collections::VecDeque;

pub const RATE: u32 = 16_000;
pub const MAX_INPUT_FRAMES: usize = 96_000;
pub const MAX_OUTPUT_FRAMES: usize = 4096;
pub const POLICY: &str = "voice_pcm16_16000_mono_v1";

pub fn frames(input: u64, rate: u32) -> Option<u64> {
    input
        .checked_mul(u64::from(RATE))?
        .checked_add(u64::from(rate).checked_sub(1)?)?
        .checked_div(u64::from(rate))
}

struct Span {
    // Rational source position in units of 1 / RATE input frames. After a
    // partial drain this anchor is the immutable emitted output boundary.
    first: u128,
    last: u64,
    start: i64,
    end: i64,
}

/// State belongs to one serial writer. Output callbacks borrow PCM only for
/// their duration. A failed callback permanently poisons this converter.
pub struct VoiceConverter {
    rate: u32,
    channels: usize,
    filter: Filter,
    samples: Vec<f32>,
    first: u64,
    received: u64,
    emitted: u64,
    spans: VecDeque<Span>,
    last_end: Option<i64>,
    // Capture time at the end of the newest output the converter has passed
    // over, whether it was written or dropped as silent fill.
    boundary: Option<i64>,
    // Input frame ranges `[first, end)` that carry real (not filled) samples.
    real: VecDeque<(u64, u64)>,
    failed: bool,
    finished: bool,
}

impl VoiceConverter {
    pub fn new(rate: u32, channels: u32) -> Result<Self, &'static str> {
        if !(8000..=384000).contains(&rate) || !(1..=8).contains(&channels) {
            return Err("unsupported voice PCM geometry");
        }
        Ok(Self {
            rate,
            channels: channels as usize,
            filter: Filter::new(rate, RATE),
            samples: Vec::new(),
            first: 0,
            received: 0,
            emitted: 0,
            spans: VecDeque::new(),
            last_end: None,
            boundary: None,
            real: VecDeque::new(),
            failed: false,
            finished: false,
        })
    }

    pub fn push(
        &mut self,
        input: &[f32],
        start: i64,
        end: i64,
        write: &mut impl FnMut(&[i16], i64, i64) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if self.failed
            || self.finished
            || input.is_empty()
            || !input.len().is_multiple_of(self.channels)
            || input.len() / self.channels > MAX_INPUT_FRAMES
            || start < 0
            || end <= start
            || input.iter().any(|v| !v.is_finite())
        {
            self.failed = true;
            return Err("invalid voice PCM input or converter state");
        }
        // Only the un-emitted halo can be adjusted to the next measured
        // boundary. Already written PCM and timestamps are immutable.
        if let Some(previous) = self.spans.back_mut() {
            if start <= previous.start || self.last_end.is_some_and(|n| start < n) {
                self.failed = true;
                return Err("voice PCM capture clock reversed");
            }
            previous.end = start;
        }
        let first = self.received;
        self.received = self
            .received
            .checked_add((input.len() / self.channels) as u64)
            .ok_or("voice PCM frame overflow")?;
        self.spans.push_back(Span {
            first: u128::from(first) * u128::from(RATE),
            last: self.received,
            start,
            end,
        });
        match self.real.back_mut() {
            Some(range) if range.1 == first => range.1 = self.received,
            _ => self.real.push_back((first, self.received)),
        }
        for frame in input.chunks_exact(self.channels) {
            self.samples.push(
                (frame.iter().map(|v| f64::from(*v)).sum::<f64>() / self.channels as f64) as f32,
            );
        }
        self.drain(false, write)
    }

    /// Feed `frames` input frames of digital silence covering capture time
    /// `[start, end)`, so a capture gap or a verified silent stretch keeps the
    /// converter's filter state and clock continuous instead of ending the
    /// stream. Outputs the silence alone determines are not written: the caller
    /// represents that time as missing or quiet. Real audio before the gap
    /// still ends with its exact filter tail, and real audio after it starts
    /// from the same filter state, as if the zeros had been captured.
    ///
    /// One run is at most `limits::MAX_SILENCE_NANOSECONDS` at the input rate;
    /// native callers finish the converter and start a new one for longer gaps.
    pub fn push_silence(
        &mut self,
        frames: usize,
        start: i64,
        end: i64,
        write: &mut impl FnMut(&[i16], i64, i64) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if self.failed
            || self.finished
            || frames == 0
            || frames as u128 * 1_000_000_000
                > u128::from(limits::MAX_SILENCE_NANOSECONDS) * u128::from(self.rate)
            || start < 0
            || end <= start
        {
            self.failed = true;
            return Err("invalid voice PCM silence or converter state");
        }
        // Split proportionally so each push keeps within the input bound.
        let mut done = 0usize;
        while done < frames {
            let count = (frames - done).min(MAX_INPUT_FRAMES);
            let at = |frame: usize| {
                start + ((end - start) as i128 * frame as i128 / frames as i128) as i64
            };
            let (from, to) = (at(done), at(done + count));
            if to <= from {
                self.failed = true;
                return Err("voice PCM silence is shorter than one clock tick");
            }
            if let Some(previous) = self.spans.back_mut() {
                if from <= previous.start || self.last_end.is_some_and(|n| from < n) {
                    self.failed = true;
                    return Err("voice PCM capture clock reversed");
                }
                previous.end = from;
            }
            let first = self.received;
            self.received = self
                .received
                .checked_add(count as u64)
                .ok_or("voice PCM frame overflow")?;
            self.spans.push_back(Span {
                first: u128::from(first) * u128::from(RATE),
                last: self.received,
                start: from,
                end: to,
            });
            self.samples.resize(self.samples.len() + count, 0.0);
            self.drain(false, write)?;
            done += count;
        }
        Ok(())
    }

    pub fn finish(
        &mut self,
        write: &mut impl FnMut(&[i16], i64, i64) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if self.failed {
            return Err("voice PCM converter failed");
        }
        if self.finished {
            return Ok(());
        }
        self.drain(true, write)?;
        self.finished = true;
        Ok(())
    }

    fn drain(
        &mut self,
        finalizing: bool,
        write: &mut impl FnMut(&[i16], i64, i64) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let target = frames(self.received, self.rate).ok_or("voice PCM frame overflow")?;
        let mut pcm = Vec::with_capacity(MAX_OUTPUT_FRAMES);
        let mut packet_start = 0;
        let mut packet_end = 0;
        while self.emitted < target {
            let position = u128::from(self.emitted) * u128::from(self.rate);
            let base = (position / u128::from(RATE)) as u64;
            let half = self.filter.half as u64;
            if !finalizing && base + half >= self.received {
                break;
            }
            if self
                .spans
                .front()
                .is_some_and(|s| position >= u128::from(s.last) * u128::from(RATE))
            {
                if !pcm.is_empty() {
                    self.emit(&pcm, packet_start, packet_end, write)?;
                    pcm.clear();
                }
                self.spans.pop_front();
                continue;
            }
            // Output determined only by filled silence is not written. It is
            // still passed over, so the converter's clock stays continuous.
            if !self.touches_real(base) {
                if !pcm.is_empty() {
                    self.emit(&pcm, packet_start, packet_end, write)?;
                    pcm.clear();
                }
                self.boundary = Some(self.timestamp(position + u128::from(self.rate))?);
                self.emitted += 1;
                continue;
            }
            if pcm.is_empty() {
                packet_start = self.timestamp(position)?;
            }
            // The next output position can lie beyond this input span (for
            // example 479 source frames at 48 kHz). Evaluate it in the accepted
            // next span so adjacent output callbacks share one boundary;
            // clamping here would invent a short gap before that callback.
            packet_end = self.timestamp(position + u128::from(self.rate))?;
            let value = if self.rate == RATE {
                self.samples[(self.emitted - self.first) as usize]
            } else {
                self.filter
                    .sample_from(&self.samples, self.emitted, self.rate, self.first)
            };
            pcm.push((value.clamp(-1.0, 1.0) * 32767.0).round() as i16);
            self.emitted += 1;
            if pcm.len() == MAX_OUTPUT_FRAMES {
                self.emit(&pcm, packet_start, packet_end, write)?;
                pcm.clear();
            }
        }
        if !pcm.is_empty() {
            self.emit(&pcm, packet_start, packet_end, write)?;
        }
        // A later hardware timestamp may refine only the un-emitted halo.
        // Re-fitting the entire previous callback would move an already
        // published boundary backwards even for sub-frame clock jitter.
        let position = u128::from(self.emitted) * u128::from(self.rate);
        while self
            .spans
            .front()
            .is_some_and(|s| position >= u128::from(s.last) * u128::from(RATE))
        {
            self.spans.pop_front();
        }
        if let Some(span) = self.spans.front_mut() {
            if position > span.first {
                span.first = position;
                span.start = self.boundary.ok_or("voice PCM output anchor missing")?;
            }
        }
        let next = (u128::from(self.emitted) * u128::from(self.rate) / u128::from(RATE)) as u64;
        let keep = next.saturating_sub(self.filter.half as u64);
        while self.real.front().is_some_and(|range| range.1 <= keep) {
            self.real.pop_front();
        }
        let discard = keep
            .saturating_sub(self.first)
            .min(self.samples.len() as u64) as usize;
        self.samples.drain(..discard);
        self.first += discard as u64;
        Ok(())
    }

    /// Whether the output centred on input position `base` lies on real (not
    /// filled) input. Its value still reads the filled zeros next to it, so it is
    /// exactly what converting with real zeros would give there; outputs centred
    /// on filled silence are the caller's gap or quiet, never audio, and are not
    /// written (a filter tail beyond the last real sample would otherwise extend
    /// the input's coverage by a fraction of a millisecond at every seam).
    fn touches_real(&self, base: u64) -> bool {
        self.real
            .iter()
            .any(|&(first, end)| first <= base && base < end)
    }

    fn timestamp(&self, position: u128) -> Result<i64, &'static str> {
        let span = self
            .spans
            .iter()
            .find(|span| position < u128::from(span.last) * u128::from(RATE))
            .or_else(|| self.spans.back())
            .ok_or("voice PCM timestamp missing")?;
        let relative = position.saturating_sub(span.first);
        let width = u128::from(span.last) * u128::from(RATE) - span.first;
        // The final fractional sample ends at the actual captured endpoint.
        Ok(span.start + (relative.min(width) * (span.end - span.start) as u128 / width) as i64)
    }

    fn emit(
        &mut self,
        pcm: &[i16],
        start: i64,
        end: i64,
        write: &mut impl FnMut(&[i16], i64, i64) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if end <= start || self.last_end.is_some_and(|n| start < n) {
            self.failed = true;
            return Err("voice PCM output clock reversed");
        }
        if let Err(error) = write(pcm, start, end) {
            self.failed = true;
            return Err(error);
        }
        self.last_end = Some(end);
        self.boundary = Some(end);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn convert(rate: u32, channels: u32, input: &[f32], block: usize) -> Vec<i16> {
        let mut converter = VoiceConverter::new(rate, channels).unwrap();
        let mut result = Vec::new();
        let mut count = 0u64;
        let mut write = |pcm: &[i16], _, _| {
            result.extend_from_slice(pcm);
            Ok(())
        };
        for chunk in input.chunks(block * channels as usize) {
            let first = count;
            count += (chunk.len() / channels as usize) as u64;
            converter
                .push(
                    chunk,
                    (first * 1_000_000_000 / u64::from(rate)) as i64,
                    (count * 1_000_000_000 / u64::from(rate)) as i64,
                    &mut write,
                )
                .unwrap();
        }
        converter.finish(&mut write).unwrap();
        result
    }
    #[test]
    fn packet_boundaries_do_not_change_pcm_or_fractional_tail() {
        for rate in [8000, 16000, 44100, 48000, 96000, 384000] {
            let input: Vec<f32> = (0..10007)
                .flat_map(|n| [((n as f32) * 0.1).sin() * 0.4, 0.2])
                .collect();
            let expected = convert(rate, 2, &input, 10007);
            assert_eq!(expected.len() as u64, frames(10007, rate).unwrap());
            for block in [1, 7, 127, 4096] {
                assert_eq!(
                    convert(rate, 2, &input, block),
                    expected,
                    "rate={rate} block={block}"
                );
            }
        }
    }
    #[test]
    fn opposite_channels_cancel_and_failed_writes_are_terminal() {
        assert!(convert(48000, 2, &[0.5, -0.5].repeat(5000), 257)
            .iter()
            .all(|v| *v == 0));
        let mut converter = VoiceConverter::new(48000, 1).unwrap();
        assert!(converter
            .push(&[0.1; 4096], 0, 85333333, &mut |_, _, _| Err("disk full"))
            .is_err());
        assert!(converter.finish(&mut |_, _, _| Ok(())).is_err());
    }
    #[test]
    fn four_hour_frame_arithmetic_does_not_round_per_packet() {
        for rate in [44100, 48000, 96000, 384000] {
            assert_eq!(frames(u64::from(rate) * 14400, rate), Some(16000 * 14400));
            assert!(frames(u64::from(rate) * 14400 + 1, rate).unwrap() <= 16000 * 14400 + 2);
        }
    }

    #[test]
    fn measured_jitter_refines_only_unwritten_filter_halo() {
        for rate in [16000u32, 44100, 48000] {
            let mut converter = VoiceConverter::new(rate, 2).unwrap();
            let mut saved = 0;
            let mut last = 0;
            let mut write = |pcm: &[i16], start, end| {
                assert!(start >= last && end > start);
                saved += pcm.len();
                last = end;
                Ok(())
            };
            for index in 0..200i64 {
                let start =
                    1_000_000_000 + index * 20_000_000 + if index % 2 == 0 { 0 } else { -3000 };
                converter
                    .push(
                        &vec![0.125; rate as usize / 50 * 2],
                        start,
                        start + 20_000_000,
                        &mut write,
                    )
                    .unwrap();
            }
            converter.finish(&mut write).unwrap();
            assert_eq!(saved, 64000);
            assert_eq!(last, 5_000_000_000 - 3000);
        }
    }

    #[test]
    fn fractional_packet_boundaries_do_not_invent_output_clock_gaps() {
        for rate in [44100, 48000, 96000] {
            let input: Vec<_> = (0..479 * 160)
                .map(|n| (n as f32 * 0.031).sin() * 0.25)
                .collect();
            let origin = 1_000_000_000;
            let at = |frame: usize| origin + (frame as i64 * 10_000_000 / i64::from(rate)) * 100;
            let mut reference = None;
            for block in [input.len(), 479] {
                let mut converter = VoiceConverter::new(rate, 1).unwrap();
                let mut samples = Vec::new();
                let mut previous = origin;
                let mut write = |pcm: &[i16], start, end| {
                    assert_eq!(start, previous, "rate={rate} block={block}");
                    assert!(end > start);
                    samples.extend_from_slice(pcm);
                    previous = end;
                    Ok(())
                };
                let mut received = 0;
                for chunk in input.chunks(block) {
                    let first = received;
                    received += chunk.len();
                    converter
                        .push(chunk, at(first), at(received), &mut write)
                        .unwrap();
                }
                converter.finish(&mut write).unwrap();
                assert_eq!(previous, at(input.len()));
                assert_eq!(
                    samples.len() as u64,
                    frames(input.len() as u64, rate).unwrap()
                );
                if let Some(expected) = &reference {
                    assert_eq!(&samples, expected, "packetization changed PCM at {rate} Hz");
                } else {
                    reference = Some(samples);
                }
            }
        }
    }

    #[test]
    fn a_capture_discontinuity_retains_its_actual_gap_between_streams() {
        let mut intervals = Vec::new();
        let mut count = 0;
        for start in [1_000_000_000, 1_100_000_000] {
            let mut converter = VoiceConverter::new(48000, 1).unwrap();
            let mut write = |pcm: &[i16], first, end| {
                count += pcm.len();
                intervals.push((first, end));
                Ok(())
            };
            // Native capture starts a fresh converter at a known gap/epoch.
            converter
                .push(&[0.125; 479], start, start + 9_979_100, &mut write)
                .unwrap();
            converter.finish(&mut write).unwrap();
        }
        assert_eq!(count, 320);
        assert_eq!(intervals.first().unwrap().0, 1_000_000_000);
        let preceding = intervals
            .iter()
            .rfind(|(start, _)| *start < 1_100_000_000)
            .unwrap();
        let following = intervals
            .iter()
            .find(|(start, _)| *start >= 1_100_000_000)
            .unwrap();
        assert_eq!(preceding.1, 1_009_979_100);
        assert_eq!(following.0, 1_100_000_000);
    }

    // 16 kHz output index of a capture time on the test's own clock.
    fn index_at(time: i64, origin: i64) -> usize {
        // Round: a packet that starts inside a seam has a start time truncated to the nanosecond.
        (((time - origin) as i128 * 16_000 + 500_000_000) / 1_000_000_000) as usize
    }

    /// Converts signal, a silent gap and signal again; returns the written
    /// output placed on its absolute 16 kHz positions (zeros where unwritten).
    fn convert_with_gap(rate: u32, signal: &[f32], gap: usize, silent: bool) -> Vec<i16> {
        let origin = 1_000_000_000_i64;
        let at = |frame: usize| origin + (frame as i128 * 1_000_000_000 / i128::from(rate)) as i64;
        let mut converter = VoiceConverter::new(rate, 1).unwrap();
        let mut output =
            vec![0i16; frames((signal.len() * 2 + gap) as u64, rate).unwrap() as usize + 4];
        let mut previous_end = origin;
        let mut write = |pcm: &[i16], start: i64, end: i64| {
            assert!(start >= previous_end, "output clock went backwards");
            let first = index_at(start, origin);
            output[first..first + pcm.len()].copy_from_slice(pcm);
            previous_end = end;
            Ok(())
        };
        let mut position = 0;
        for chunk in signal.chunks(479) {
            converter
                .push(chunk, at(position), at(position + chunk.len()), &mut write)
                .unwrap();
            position += chunk.len();
        }
        if silent {
            converter
                .push_silence(gap, at(position), at(position + gap), &mut write)
                .unwrap();
        } else {
            converter
                .push(
                    &vec![0.0; gap],
                    at(position),
                    at(position + gap),
                    &mut write,
                )
                .unwrap();
        }
        position += gap;
        for chunk in signal.chunks(479) {
            converter
                .push(chunk, at(position), at(position + chunk.len()), &mut write)
                .unwrap();
            position += chunk.len();
        }
        converter.finish(&mut write).unwrap();
        output
    }

    #[test]
    fn filled_silence_keeps_the_converter_continuous_across_a_gap() {
        // Output equals converting the same samples with real zeros in the gap:
        // no restart, no halo flush, no step at either seam.
        for rate in [16_000u32, 44_100, 48_000] {
            let signal: Vec<f32> = (0..rate as usize)
                .map(|n| (n as f32 * 2.0 * std::f32::consts::PI * 1000.0 / rate as f32).sin() * 0.5)
                .collect();
            for gap in [1usize, 479, rate as usize / 4, rate as usize * 2] {
                let mut expected = convert_with_gap(rate, &signal, gap, false);
                let filled = convert_with_gap(rate, &signal, gap, true);
                // Only outputs centred on the silence are not written.
                for (index, value) in expected.iter_mut().enumerate() {
                    let centre = index as u64 * u64::from(rate) / 16_000;
                    let real = centre < signal.len() as u64
                        || (centre >= (signal.len() + gap) as u64
                            && centre < (signal.len() * 2 + gap) as u64);
                    if !real {
                        *value = 0;
                    }
                }
                let differing = filled.iter().zip(&expected).position(|(a, b)| a != b);
                assert!(
                    differing.is_none(),
                    "rate={rate} gap={gap} first difference at output {differing:?}: {:?} vs {:?}",
                    differing.map(|i| filled[i]),
                    differing.map(|i| expected[i]),
                );
            }
        }
    }

    #[test]
    fn filled_silence_alone_writes_nothing_and_a_long_gap_stays_bounded() {
        let mut converter = VoiceConverter::new(48_000, 1).unwrap();
        let written = std::cell::Cell::new(0);
        let mut write = |pcm: &[i16], _, _| {
            written.set(written.get() + pcm.len());
            Ok(())
        };
        converter
            .push(&[0.25; 4800], 0, 100_000_000, &mut write)
            .unwrap();
        let after_signal = written.get();
        // A 16 s silence pushed in several calls keeps no more than the filter
        // support in memory and writes only what the real audio influenced.
        let mut clock = 100_000_000_i64;
        for _ in 0..16 {
            converter
                .push_silence(48_000, clock, clock + 1_000_000_000, &mut write)
                .unwrap();
            clock += 1_000_000_000;
            assert!(converter.samples.len() < 4096 && converter.spans.len() <= 4);
        }
        assert!(
            written.get() > after_signal && written.get() <= 1600 + converter.filter.half as usize
        );
        assert!(converter.push_silence(0, 0, 1, &mut write).is_err());
        let mut failing = VoiceConverter::new(48_000, 1).unwrap();
        assert!(failing
            .push_silence(16 * 48_000 + 1, 0, 1_000_000_000, &mut write)
            .is_err());
    }

    #[test]
    fn one_silent_run_is_limited_to_sixteen_seconds_at_every_input_rate() {
        for rate in [16_000u32, 44_100, 48_000, 96_000] {
            let limit = rate as usize * 16;
            let mut write = |_: &[i16], _, _| Ok(());
            let mut converter = VoiceConverter::new(rate, 1).unwrap();
            converter
                .push_silence(limit, 0, 16_000_000_000, &mut write)
                .unwrap();
            let mut converter = VoiceConverter::new(rate, 1).unwrap();
            assert!(
                converter
                    .push_silence(limit + 1, 0, 16_000_000_000, &mut write)
                    .is_err(),
                "{rate} Hz"
            );
        }
    }

    #[test]
    #[ignore = "four hours of actual 48kHz streaming DSP; run in release"]
    fn four_hours_keep_exact_frame_count_and_bounded_memory() {
        let rate = 48000u32;
        let mut converter = VoiceConverter::new(rate, 2).unwrap();
        let packet = vec![0.125f32; 4096 * 2];
        let total = u64::from(rate) * 14400;
        let mut received = 0;
        let mut saved = 0;
        let mut peak = 0;
        let mut last_end = 0;
        while received < total {
            let count = (total - received).min(4096);
            let start = received * 1_000_000_000 / u64::from(rate);
            received += count;
            let end = received * 1_000_000_000 / u64::from(rate);
            converter
                .push(
                    &packet[..count as usize * 2],
                    start as i64,
                    end as i64,
                    &mut |pcm, _, end| {
                        assert!(pcm.iter().all(|n| *n == 4096));
                        saved += pcm.len() as u64;
                        last_end = end;
                        Ok(())
                    },
                )
                .unwrap();
            peak = peak.max(converter.samples.capacity());
            assert!(converter.spans.len() <= 2);
        }
        converter
            .finish(&mut |pcm, _, end| {
                saved += pcm.len() as u64;
                last_end = end;
                Ok(())
            })
            .unwrap();
        assert_eq!(saved, 16000 * 14400);
        assert_eq!(last_end, 14400 * 1_000_000_000);
        assert!(peak <= 16384, "retained sample capacity {peak}");
    }
}
