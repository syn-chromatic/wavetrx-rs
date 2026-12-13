use std::path::Path;

use super::resolver::RxMagnitudes;
use super::resolver::RxResolver;

use crate::audio::spectrum::FourierMagnitude;
use crate::audio::spectrum::Normalizer;
use crate::audio::types::AudioSpec;
use crate::audio::types::NormSamples;

use crate::protocol::profile::Profile;
use crate::protocol::profile::SizedPulses;
use crate::utils::bits_to_string;
use crate::utils::read_wav_file;

use crate::consts::CONTEXT_BITS;
use crate::consts::DB_THRESHOLD;
use crate::consts::END_BASELINE_SLOTS;
use crate::consts::END_ECHO_ALLOWANCE;
use crate::consts::END_JUMP;
use crate::consts::END_JUMP_MARGIN;
use crate::consts::LONG_MARKER_SLOTS;
use crate::consts::DRIFT_STEP;
use crate::consts::MAX_FRAME_BYTES;
use crate::consts::NEXT_ECHO_ALLOWANCE;
use crate::consts::NEXT_THRESHOLD;

pub struct Receiver {
    profile: Profile,
    pulses: SizedPulses,
    spec: AudioSpec,
    bits: Vec<u8>,
    buffer: NormSamples,
    resolver: RxResolver,
    magnitude: FourierMagnitude,
    st_idx: Option<usize>,
    reader: ToneReader,
    frame: Frame,
}

impl Receiver {
    pub fn new(profile: Profile, spec: AudioSpec) -> Self {
        let pulses: SizedPulses = profile.pulses.into_sized(&spec);
        let buffer: NormSamples = NormSamples::new();
        let bits: Vec<u8> = Vec::new();
        let resolver: RxResolver = RxResolver::new();
        let magnitude: FourierMagnitude = FourierMagnitude::new(&pulses, &spec);
        let st_idx: Option<usize> = None;
        let reader: ToneReader = ToneReader::new(&profile, &pulses, &spec);
        Receiver {
            profile,
            pulses,
            spec,
            bits,
            buffer,
            resolver,
            magnitude,
            st_idx,
            reader,
            frame: Frame::new(),
        }
    }

    pub fn from_file<P>(profile: Profile, filename: P) -> Self
    where
        P: AsRef<Path>,
    {
        let (mut buffer, spec) = read_wav_file(filename);
        buffer.normalize(1.0, 0.1);

        let pulses: SizedPulses = profile.pulses.into_sized(&spec);
        let bits: Vec<u8> = Vec::new();
        let resolver: RxResolver = RxResolver::new();
        let magnitude: FourierMagnitude = FourierMagnitude::new(&pulses, &spec);
        let st_idx: Option<usize> = None;
        let reader: ToneReader = ToneReader::new(&profile, &pulses, &spec);

        Self {
            profile,
            pulses,
            spec,
            bits,
            buffer,
            resolver,
            magnitude,
            st_idx,
            reader,
            frame: Frame::new(),
        }
    }

    pub fn add_samples(&mut self, samples: &mut NormSamples) {
        self.buffer.0.append(&mut samples.0);
    }

    pub fn analyze_buffer(&mut self) -> Option<String> {
        let tone_size: usize = self.pulses.tone_size();

        if let Some(st_idx) = self.st_idx {
            if self.buffer.0.len() > (st_idx + tone_size) {
                return self.read_ahead(st_idx);
            }
        } else {
            if self.buffer.0.len() >= (tone_size * 8) {
                if let Some(st_idx) = self.find_start_idx() {
                    self.set_st_idx(st_idx);
                    println!("# Detected Start Signal");
                } else {
                    self.refresh_all_states();
                }
            }
        }
        None
    }

    pub fn bits_received(&self) -> usize {
        self.bits.len()
    }

    pub fn is_locked(&self) -> bool {
        self.st_idx.is_some()
    }

    pub fn save_buffer(&self, filename: &str) {
        self.buffer.save_file(filename, &self.spec);
    }
}

impl Receiver {
    fn set_st_idx(&mut self, idx: usize) {
        self.st_idx = Some(idx);
    }

    fn unset_st_idx(&mut self) {
        self.st_idx = None;
    }

    fn refresh_all_states(&mut self) {
        self.drain_buffer();
        self.clear_bits();
        self.resolver.reset();
        self.frame = Frame::new();
        self.unset_st_idx();
    }

    fn drain_buffer(&mut self) {
        if let Some(st_idx) = self.st_idx {
            self.drain_buffer_to_start_index(st_idx)
        } else {
            let keep: usize = (self.pulses.tone_size() * 8).max(self.start_search_size());
            let idx: usize = self.buffer.0.len().saturating_sub(keep);
            self.drain_buffer_to_start_index(idx);
        }
        self.buffer.0.shrink_to_fit();
    }

    fn clear_bits(&mut self) {
        self.bits.clear();
        self.bits.shrink_to_fit();
    }

    fn drain_buffer_to_start_index(&mut self, idx: usize) {
        if idx < self.buffer.0.len() {
            self.buffer.0.drain(..idx);
        } else {
            self.buffer.0.clear();
        }
    }

    fn read_ahead(&mut self, mut st_idx: usize) -> Option<String> {
        let tone_size: usize = self.pulses.tone_size();
        let pulse_size: usize = tone_size + self.pulses.gap_size();
        let shift: usize = (tone_size / 8).max(1);

        if !self.frame.started {
            self.frame.started = true;
            st_idx += pulse_size;
            self.set_st_idx(st_idx);
        }

        loop {
            let first: bool = self.frame.phase == Phase::Next && self.frame.diffs.is_empty();
            let reach: usize = if first { pulse_size / 2 } else { shift };
            if st_idx + tone_size + reach >= self.buffer.0.len() {
                break;
            }
            match self.frame.phase {
                Phase::Next => {
                    st_idx = if first {
                        self.align_first_next(st_idx, reach)
                    } else {
                        let best: usize = self.align_next(st_idx, shift);
                        if best > st_idx {
                            st_idx + (best - st_idx).min(DRIFT_STEP)
                        } else {
                            st_idx - (st_idx - best).min(DRIFT_STEP)
                        }
                    };
                    let t: Tones = self.reader.read(&self.buffer.0, st_idx);
                    let others: f32 = t.max_except(&[Tone::Next, Tone::Low, Tone::High, self.frame.prev]);
                    if t.next - others < NEXT_THRESHOLD || t.next - t.low.max(t.high) < -NEXT_ECHO_ALLOWANCE {
                        self.refresh_all_states();
                        return None;
                    }
                    self.frame.phase = Phase::Data;
                }
                Phase::Data => {
                    let t: Tones = self.read_peak(st_idx, shift);
                    if self.is_end(&t) {
                        let result: Option<String> = self.finish_frame();
                        self.refresh_all_states();
                        return result;
                    }
                    let diff: f32 = t.high - t.low;
                    self.frame.diffs.push(diff);
                    self.frame.history.push([t.low, t.high, t.end]);
                    let threshold: f32 = if self.frame.diffs.len() >= 4 {
                        split_threshold(&self.frame.diffs)
                    } else {
                        0.0
                    };
                    let bit: u8 = (diff > threshold) as u8;
                    self.frame.prev = if bit == 1 { Tone::High } else { Tone::Low };
                    self.bits.push(bit);
                    if self.frame.diffs.len() > MAX_FRAME_BYTES * 8 {
                        self.refresh_all_states();
                        return None;
                    }
                    self.frame.phase = Phase::Next;
                }
            }
            st_idx += pulse_size;
            self.set_st_idx(st_idx);
        }
        None
    }

    fn is_end(&self, t: &Tones) -> bool {
        let n: usize = self.frame.diffs.len();
        if n == 0 || n % 8 != 0 {
            return false;
        }
        let prev: Tone = self.frame.prev;
        let over_low: bool = t.end - t.low >= DB_THRESHOLD;
        let over_high: bool = t.end - t.high >= DB_THRESHOLD
            || (prev == Tone::High && t.end - t.high >= -END_ECHO_ALLOWANCE);
        if over_low && over_high {
            return true;
        }
        if self.frame.history.len() < END_BASELINE_SLOTS {
            return false;
        }
        let base = |i: usize| -> f32 {
            let mut v: Vec<f32> = self.frame.history.iter().map(|h| h[i]).collect();
            v.sort_by(|a, b| a.total_cmp(b));
            v[v.len() / 2]
        };
        let low: f32 = t.low - base(0);
        let high: f32 = t.high - base(1);
        let end: f32 = t.end - base(2);
        end >= END_JUMP && end - low.max(high) >= END_JUMP_MARGIN
    }

    fn finish_frame(&mut self) -> Option<String> {
        let n: usize = self.frame.diffs.len();
        if n == 0 || n % 8 != 0 {
            return None;
        }
        let bits: Vec<u8> = decide_bits(&self.frame.diffs);
        let string: String = bits_to_string(&bits);
        println!("\n# Decoded Bits: {}\n", string);
        Some(string)
    }

    fn read_peak(&self, st_idx: usize, shift: usize) -> Tones {
        let step: usize = (shift / 6).max(1);
        let mut peak: Tones = Tones {
            low: f32::NEG_INFINITY,
            next: f32::NEG_INFINITY,
            high: f32::NEG_INFINITY,
            start: f32::NEG_INFINITY,
            end: f32::NEG_INFINITY,
        };
        let mut idx: usize = st_idx.saturating_sub(shift);
        while idx <= st_idx + shift {
            let t: Tones = self.reader.read(&self.buffer.0, idx);
            peak.low = peak.low.max(t.low);
            peak.next = peak.next.max(t.next);
            peak.high = peak.high.max(t.high);
            peak.start = peak.start.max(t.start);
            peak.end = peak.end.max(t.end);
            idx += step;
        }
        peak
    }

    fn align_first_next(&self, st_idx: usize, reach: usize) -> usize {
        let step: usize = (reach / 32).max(1);
        let mut best_idx: usize = st_idx;
        let mut best: f32 = f32::NEG_INFINITY;
        let mut idx: usize = st_idx.saturating_sub(reach);
        while idx <= st_idx + reach {
            let t: Tones = self.reader.read(&self.buffer.0, idx);
            let margin: f32 = t.next - t.max_except(&[Tone::Next, Tone::Start]);
            if margin > best {
                best = margin;
                best_idx = idx;
            }
            idx += step;
        }
        best_idx
    }

    fn align_next(&self, st_idx: usize, shift: usize) -> usize {
        let step: usize = (shift / 8).max(1);
        let mut best_idx: usize = st_idx;
        let mut best: f32 = f32::NEG_INFINITY;
        let mut idx: usize = st_idx.saturating_sub(shift);
        while idx <= st_idx + shift {
            let t: Tones = self.reader.read(&self.buffer.0, idx);
            let margin: f32 = t.next - t.max_except(&[Tone::Next]);
            if margin > best {
                best = margin;
                best_idx = idx;
            }
            idx += step;
        }
        best_idx
    }

    fn find_start_idx(&mut self) -> Option<usize> {
        let tone_size: usize = self.pulses.tone_size();
        let gap_size: usize = self.pulses.gap_size();
        let pulse_size: usize = tone_size + gap_size;
        let long_size: usize = tone_size * LONG_MARKER_SLOTS + gap_size * (LONG_MARKER_SLOTS - 1);
        let frequency: f32 = self.profile.markers.start.hz();
        let skip: usize = self.get_minimum_chunk_size(frequency, 8).max(1);
        let fine: usize = (tone_size / 64).max(1);
        let coarse: usize = fine * 4;
        let reach: usize = long_size + gap_size + pulse_size;
        let needed: usize = self.start_search_size();

        let mut st_idx: usize = 0;
        while st_idx + tone_size < self.buffer.0.len() {
            let m: RxMagnitudes = self.normalized_magnitudes(st_idx);
            if m.margin_of(m.start) >= DB_THRESHOLD {
                let from: usize = st_idx.saturating_sub(skip);
                if from + needed > self.buffer.0.len() {
                    return None;
                }

                let mut best_idx: usize = from;
                let mut best: f32 = f32::NEG_INFINITY;
                let mut idx: usize = from;
                while idx < from + reach {
                    let score: f32 = self.sync_score(idx, pulse_size);
                    if score > best {
                        best = score;
                        best_idx = idx;
                    }
                    idx += coarse;
                }
                let mut idx: usize = best_idx.saturating_sub(coarse);
                let until: usize = best_idx + coarse;
                while idx < until {
                    let score: f32 = self.sync_score(idx, pulse_size);
                    if score > best {
                        best = score;
                        best_idx = idx;
                    }
                    idx += fine;
                }

                if best >= 0.0 {
                    return Some(best_idx);
                }
            }
            st_idx += skip;
        }
        None
    }

    fn start_search_size(&self) -> usize {
        let tone_size: usize = self.pulses.tone_size();
        let gap_size: usize = self.pulses.gap_size();
        let pulse_size: usize = tone_size + gap_size;
        let long_size: usize = tone_size * LONG_MARKER_SLOTS + gap_size * (LONG_MARKER_SLOTS - 1);
        let frequency: f32 = self.profile.markers.start.hz();
        let skip: usize = self.get_minimum_chunk_size(frequency, 8).max(1);
        let coarse: usize = (tone_size / 64).max(1) * 4;
        skip + long_size + gap_size + pulse_size + coarse + pulse_size + tone_size
    }

    fn sync_score(&self, st_idx: usize, pulse_size: usize) -> f32 {
        let start: RxMagnitudes = self.normalized_magnitudes(st_idx);
        let next: RxMagnitudes = self.normalized_magnitudes(st_idx + pulse_size);
        let start_margin: f32 = start.margin_of(start.start) - DB_THRESHOLD;
        if start_margin < 0.0 {
            return start_margin - 200.0;
        }
        let rest: f32 = next.low.max(next.high).max(next.end);
        let next_margin: f32 = next.next - rest - DB_THRESHOLD;
        if next_margin < 0.0 {
            return next_margin - 100.0;
        }
        next_margin
    }

    fn normalized_window(&self, st_idx: usize) -> Vec<f32> {
        let en_idx: usize = self.get_pulse_sized_en_idx(st_idx);
        let mut window: Vec<f32> = self.buffer.0[st_idx..en_idx].to_vec();
        let mut normalizer: Normalizer<'_> = Normalizer::new(&mut window);
        normalizer.normalize_floor(1.0, 0.0);
        window
    }

    fn normalized_magnitudes(&self, st_idx: usize) -> RxMagnitudes {
        let window: Vec<f32> = self.normalized_window(st_idx);
        self.get_magnitudes(&window)
    }

    fn get_magnitudes(&self, samples: &[f32]) -> RxMagnitudes {
        let frequencies: [f32; 5] = [
            self.profile.markers.start.hz(),
            self.profile.markers.end.hz(),
            self.profile.markers.next.hz(),
            self.profile.bits.high.hz(),
            self.profile.bits.low.hz(),
        ];
        let m: Vec<f32> = self.magnitude.get_magnitudes(samples, &frequencies);
        RxMagnitudes::new(m[0], m[1], m[2], m[3], m[4], DB_THRESHOLD)
    }

    fn get_minimum_chunk_size(&self, frequency: f32, cycles: usize) -> usize {
        let time_for_one_cycle: f32 = 1.0 / frequency;
        let chunk_time: f32 = cycles as f32 * time_for_one_cycle;
        (chunk_time * self.spec.sample_rate() as f32).ceil() as usize
    }

    fn get_pulse_sized_en_idx(&self, st_idx: usize) -> usize {
        let en_idx: usize = st_idx + self.pulses.tone_size();
        if en_idx > self.buffer.0.len() {
            return self.buffer.0.len();
        }
        en_idx
    }
}

#[allow(dead_code)]
fn print_detected_magnitudes(magnitudes: &RxMagnitudes) {
    let fields: [(&str, f32); 5] = [
        ("Start", magnitudes.start),
        ("End", magnitudes.end),
        ("High", magnitudes.high),
        ("Low", magnitudes.low),
        ("Next", magnitudes.next),
    ];

    let mut printed: bool = false;
    for (label, value) in fields.iter() {
        if magnitudes.within_threshold(*value) {
            if printed {
                print!(" | ");
            }
            print!("{}: {:.2} dB", label, value);
            printed = true;
        }
    }

    if printed {
        println!();
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Tone {
    Low,
    Next,
    High,
    Start,
    End,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Phase {
    Next,
    Data,
}

struct Frame {
    started: bool,
    phase: Phase,
    prev: Tone,
    diffs: Vec<f32>,
    history: Vec<[f32; 3]>,
}

impl Frame {
    fn new() -> Self {
        Frame {
            started: false,
            phase: Phase::Next,
            prev: Tone::Start,
            diffs: Vec::new(),
            history: Vec::new(),
        }
    }
}

struct Tones {
    low: f32,
    next: f32,
    high: f32,
    start: f32,
    end: f32,
}

impl Tones {
    fn get(&self, tone: Tone) -> f32 {
        match tone {
            Tone::Low => self.low,
            Tone::Next => self.next,
            Tone::High => self.high,
            Tone::Start => self.start,
            Tone::End => self.end,
        }
    }

    fn max_except(&self, skip: &[Tone]) -> f32 {
        [Tone::Low, Tone::Next, Tone::High, Tone::Start, Tone::End]
            .iter()
            .filter(|t| !skip.contains(t))
            .map(|&t| self.get(t))
            .fold(f32::NEG_INFINITY, f32::max)
    }
}

struct ToneReader {
    offset: usize,
    basis: [(Vec<f32>, Vec<f32>); 5],
    scale: f32,
}

impl ToneReader {
    fn new(profile: &Profile, pulses: &SizedPulses, spec: &AudioSpec) -> Self {
        let tone_size: usize = pulses.tone_size();
        let size: usize = (tone_size * 2 / 3).max(2);
        let offset: usize = (tone_size - size) / 2;
        let rate: f32 = spec.sample_rate() as f32;
        let freqs: [f32; 5] = [
            profile.bits.low.hz(),
            profile.markers.next.hz(),
            profile.bits.high.hz(),
            profile.markers.start.hz(),
            profile.markers.end.hz(),
        ];
        let make = |f: f32| -> (Vec<f32>, Vec<f32>) {
            let mut c: Vec<f32> = Vec::with_capacity(size);
            let mut s: Vec<f32> = Vec::with_capacity(size);
            for n in 0..size {
                let w: f32 = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * n as f32 / (size - 1) as f32).cos();
                let a: f32 = 2.0 * std::f32::consts::PI * f * n as f32 / rate;
                c.push(w * a.cos());
                s.push(w * a.sin());
            }
            (c, s)
        };
        let basis: [(Vec<f32>, Vec<f32>); 5] = [make(freqs[0]), make(freqs[1]), make(freqs[2]), make(freqs[3]), make(freqs[4])];
        ToneReader {
            offset,
            basis,
            scale: 4.0 / size as f32,
        }
    }

    fn read(&self, samples: &[f32], st_idx: usize) -> Tones {
        let from: usize = (st_idx + self.offset).min(samples.len());
        let window: &[f32] = &samples[from..];
        let level = |(c, s): &(Vec<f32>, Vec<f32>)| -> f32 {
            let mut re: f32 = 0.0;
            let mut im: f32 = 0.0;
            for ((x, cc), ss) in window.iter().zip(c.iter()).zip(s.iter()) {
                re += x * cc;
                im += x * ss;
            }
            20.0 * ((re * re + im * im).sqrt() * self.scale + 1e-12).log10()
        };
        Tones {
            low: level(&self.basis[0]),
            next: level(&self.basis[1]),
            high: level(&self.basis[2]),
            start: level(&self.basis[3]),
            end: level(&self.basis[4]),
        }
    }
}

fn split_threshold(values: &[f32]) -> f32 {
    let mut v: Vec<f32> = values.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    if v.len() < 2 {
        return 0.0;
    }
    let mut best: f32 = f32::INFINITY;
    let mut cut: f32 = 0.0;
    for i in 1..v.len() {
        let spread = |part: &[f32]| -> f32 {
            let mean: f32 = part.iter().sum::<f32>() / part.len() as f32;
            part.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>()
        };
        let cost: f32 = spread(&v[..i]) + spread(&v[i..]);
        if cost < best {
            best = cost;
            cut = (v[i - 1] + v[i]) / 2.0;
        }
    }
    cut
}

fn decide_bits(diffs: &[f32]) -> Vec<u8> {
    let lo: f32 = diffs.iter().cloned().fold(f32::INFINITY, f32::min);
    let hi: f32 = diffs.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let mut best: Option<(f32, Vec<u8>)> = None;
    let mut seen: Vec<Vec<u8>> = Vec::new();
    let mut th: f32 = lo + 0.25;
    while th < hi {
        let start: Vec<u8> = diffs.iter().map(|&d| (d > th) as u8).collect();
        if !seen.contains(&start) {
            let bits: Vec<u8> = feedback_bits(diffs, th);
            let ones: usize = bits.iter().filter(|&&b| b == 1).count();
            if ones > 0 && ones < bits.len() {
                let cost: f32 = group_spread(diffs, &bits);
                if best.as_ref().map_or(true, |(c, _)| cost < *c) {
                    best = Some((cost, bits));
                }
            }
            seen.push(start);
        }
        th += 0.5;
    }
    match best {
        Some((_, bits)) => bits,
        None => {
            let threshold: f32 = split_threshold(diffs);
            diffs.iter().map(|&d| (d > threshold) as u8).collect()
        }
    }
}

fn context_of(bits: &[u8], i: usize, depth: usize) -> usize {
    let mut c: usize = 0;
    for k in 1..=depth {
        let bit: usize = if i >= k { bits[i - k] as usize } else { 0 };
        c = c * 2 + bit;
    }
    c
}

fn context_cuts(diffs: &[f32], bits: &[u8]) -> Vec<Vec<Option<f32>>> {
    let mut cuts: Vec<Vec<Option<f32>>> = Vec::with_capacity(CONTEXT_BITS);
    for depth in 1..=CONTEXT_BITS {
        let size: usize = 1 << depth;
        let mut sum: Vec<[f32; 2]> = vec![[0.0; 2]; size];
        let mut count: Vec<[usize; 2]> = vec![[0; 2]; size];
        for i in 0..diffs.len() {
            let c: usize = context_of(bits, i, depth);
            let b: usize = bits[i] as usize;
            sum[c][b] += diffs[i];
            count[c][b] += 1;
        }
        let level: Vec<Option<f32>> = (0..size)
            .map(|c| {
                if count[c][0] > 0 && count[c][1] > 0 {
                    let zero: f32 = sum[c][0] / count[c][0] as f32;
                    let one: f32 = sum[c][1] / count[c][1] as f32;
                    Some((zero + one) / 2.0)
                } else {
                    None
                }
            })
            .collect();
        cuts.push(level);
    }
    cuts
}

fn feedback_bits(diffs: &[f32], th: f32) -> Vec<u8> {
    let mut bits: Vec<u8> = diffs.iter().map(|&d| (d > th) as u8).collect();
    for _ in 0..15 {
        let cuts: Vec<Vec<Option<f32>>> = context_cuts(diffs, &bits);
        let mut next: Vec<u8> = Vec::with_capacity(diffs.len());
        for (i, &d) in diffs.iter().enumerate() {
            let mut cut: f32 = th;
            for depth in (1..=CONTEXT_BITS).rev() {
                if let Some(c) = cuts[depth - 1][context_of(&next, i, depth)] {
                    cut = c;
                    break;
                }
            }
            next.push((d > cut) as u8);
        }
        if next == bits {
            break;
        }
        bits = next;
    }
    bits
}

fn group_spread(diffs: &[f32], bits: &[u8]) -> f32 {
    let groups: usize = 2 << CONTEXT_BITS;
    let mut sum: Vec<f64> = vec![0.0; groups];
    let mut sq: Vec<f64> = vec![0.0; groups];
    let mut n: Vec<f64> = vec![0.0; groups];
    for i in 0..diffs.len() {
        let g: usize = context_of(bits, i, CONTEXT_BITS) * 2 + bits[i] as usize;
        let d: f64 = diffs[i] as f64;
        sum[g] += d;
        sq[g] += d * d;
        n[g] += 1.0;
    }
    let mut total: f64 = 0.0;
    for g in 0..groups {
        if n[g] > 0.0 {
            total += sq[g] - sum[g] * sum[g] / n[g];
        }
    }
    total as f32
}
