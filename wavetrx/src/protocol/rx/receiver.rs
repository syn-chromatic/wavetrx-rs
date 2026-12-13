use std::path::Path;

use super::resolver::RxMagnitudes;
use super::resolver::RxOutput;
use super::resolver::RxResolver;

use crate::audio::spectrum::FourierMagnitude;
use crate::audio::spectrum::Normalizer;
use crate::audio::types::AudioSpec;
use crate::audio::types::NormSamples;

use crate::protocol::profile::Profile;
use crate::protocol::profile::SizedPulses;
use crate::utils::bits_to_string;
use crate::utils::read_wav_file;

use crate::consts::DB_THRESHOLD;
use crate::consts::LONG_MARKER_SLOTS;
use crate::consts::READ_THRESHOLD;

pub struct Receiver {
    profile: Profile,
    pulses: SizedPulses,
    spec: AudioSpec,
    bits: Vec<u8>,
    buffer: NormSamples,
    resolver: RxResolver,
    magnitude: FourierMagnitude,
    st_idx: Option<usize>,
}

impl Receiver {
    pub fn new(profile: Profile, spec: AudioSpec) -> Self {
        let pulses: SizedPulses = profile.pulses.into_sized(&spec);
        let buffer: NormSamples = NormSamples::new();
        let bits: Vec<u8> = Vec::new();
        let resolver: RxResolver = RxResolver::new();
        let magnitude: FourierMagnitude = FourierMagnitude::new(&pulses, &spec);
        let st_idx: Option<usize> = None;
        Receiver {
            profile,
            pulses,
            spec,
            bits,
            buffer,
            resolver,
            magnitude,
            st_idx,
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

        Self {
            profile,
            pulses,
            spec,
            bits,
            buffer,
            resolver,
            magnitude,
            st_idx,
        }
    }

    pub fn add_samples(&mut self, samples: &mut NormSamples) {
        samples.normalize(1.0, 0.0);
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
        let gap_size: usize = self.pulses.gap_size();
        let size_to_next: usize = tone_size + gap_size;
        let shift: usize = (tone_size / 8).max(1);

        while (st_idx + tone_size + shift) < self.buffer.0.len() {
            if self.resolver.expects_next() {
                st_idx = self.realign_on_next(st_idx, shift);
            }
            match self.receive_bits(st_idx) {
                RxOutput::Bit(bit) => {
                    self.bits.push(bit);
                    print!("# Bits Received: {}  \r", self.bits.len());
                }
                RxOutput::End => {
                    let string: String = bits_to_string(&self.bits);
                    println!("\n# Decoded Bits: {}\n", string);
                    self.refresh_all_states();
                    return Some(string);
                }
                RxOutput::Error => {
                    self.refresh_all_states();
                    return None;
                }
                RxOutput::Undefined => {}
            }

            st_idx += size_to_next;
            self.set_st_idx(st_idx);
        }
        None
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
        let next_margin: f32 = next.margin_of(next.next) - READ_THRESHOLD;
        if next_margin < 0.0 {
            return next_margin - 100.0;
        }
        start_margin.min(next_margin)
    }

    fn realign_on_next(&self, st_idx: usize, shift: usize) -> usize {
        let step: usize = (shift / 8).max(1);
        let mut best_idx: usize = st_idx;
        let mut best: f32 = f32::NEG_INFINITY;
        let mut idx: usize = st_idx.saturating_sub(shift);
        while idx <= st_idx + shift {
            let m: RxMagnitudes = self.normalized_magnitudes(idx);
            let margin: f32 = m.margin_of(m.next);
            if margin > best {
                best = margin;
                best_idx = idx;
            }
            idx += step;
        }
        if best >= 0.0 {
            best_idx
        } else {
            st_idx
        }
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

    fn receive_bits(&mut self, st_idx: usize) -> RxOutput {
        self.re_normalize_pulse_sized_samples(st_idx);
        let samples: &[f32] = self.get_pulse_sized_samples(st_idx);
        let mut magnitudes: RxMagnitudes = self.get_magnitudes(samples);
        magnitudes.threshold = READ_THRESHOLD;
        let output: RxOutput = self.resolver.resolve(&magnitudes);
        output
    }

    fn get_start_magnitude(&self, samples: &[f32]) -> f32 {
        let frequency: f32 = self.profile.markers.start.hz();
        let magnitude: f32 = self.magnitude.get_magnitude(samples, frequency);
        magnitude
    }

    fn get_end_magnitude(&self, samples: &[f32]) -> f32 {
        let frequency: f32 = self.profile.markers.end.hz();
        let magnitude: f32 = self.magnitude.get_magnitude(samples, frequency);
        magnitude
    }

    fn get_next_magnitude(&self, samples: &[f32]) -> f32 {
        let frequency: f32 = self.profile.markers.next.hz();
        let magnitude: f32 = self.magnitude.get_magnitude(samples, frequency);
        magnitude
    }

    fn get_high_magnitude(&self, samples: &[f32]) -> f32 {
        let frequency: f32 = self.profile.bits.high.hz();
        let magnitude: f32 = self.magnitude.get_magnitude(samples, frequency);
        magnitude
    }

    fn get_low_magnitude(&self, samples: &[f32]) -> f32 {
        let frequency: f32 = self.profile.bits.low.hz();
        let magnitude: f32 = self.magnitude.get_magnitude(samples, frequency);
        magnitude
    }

    fn get_magnitudes(&self, samples: &[f32]) -> RxMagnitudes {
        let start_magnitude: f32 = self.get_start_magnitude(samples);
        let end_magnitude: f32 = self.get_end_magnitude(samples);
        let next_magnitude: f32 = self.get_next_magnitude(samples);
        let high_magnitude: f32 = self.get_high_magnitude(samples);
        let low_magnitude: f32 = self.get_low_magnitude(samples);

        let magnitudes: RxMagnitudes = RxMagnitudes::new(
            start_magnitude,
            end_magnitude,
            next_magnitude,
            high_magnitude,
            low_magnitude,
            DB_THRESHOLD,
        );

        // print_detected_magnitudes(&magnitudes);
        magnitudes
    }

    fn get_minimum_chunk_size(&self, frequency: f32, cycles: usize) -> usize {
        let time_for_one_cycle: f32 = 1.0 / frequency;
        let chunk_time: f32 = cycles as f32 * time_for_one_cycle;
        (chunk_time * self.spec.sample_rate() as f32).ceil() as usize
    }

    fn get_pulse_sized_samples<'a>(&'a self, st_idx: usize) -> &'a [f32] {
        let en_idx: usize = self.get_pulse_sized_en_idx(st_idx);
        &self.buffer.0[st_idx..en_idx]
    }

    fn get_mut_pulse_sized_samples<'a>(&'a mut self, st_idx: usize) -> &'a mut [f32] {
        let en_idx: usize = self.get_pulse_sized_en_idx(st_idx);
        &mut self.buffer.0[st_idx..en_idx]
    }

    fn re_normalize_pulse_sized_samples<'a>(&'a mut self, st_idx: usize) {
        let samples: &mut [f32] = self.get_mut_pulse_sized_samples(st_idx);

        let mut normalizer: Normalizer<'_> = Normalizer::new(samples);
        normalizer.normalize_floor(1.0, 0.0);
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
