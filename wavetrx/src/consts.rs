use std::time::Duration;

pub struct DefaultProfile;

impl DefaultProfile {
    pub const MARKER_TONE_START: f32 = 7_000.0;
    pub const MARKER_TONE_END: f32 = 9_000.0;
    pub const MARKER_TONE_NEXT: f32 = 3_000.0;

    pub const BIT_TONE_HIGH: f32 = 5_000.0;
    pub const BIT_TONE_LOW: f32 = 1_000.0;

    pub const PULSE_LENGTH_US: Duration = Duration::from_micros(1_000);
    pub const PULSE_GAP_US: Duration = Duration::from_micros(2_000);
}

pub struct FastProfile;

impl FastProfile {
    pub const MARKER_TONE_START: f32 = 7_000.0;
    pub const MARKER_TONE_END: f32 = 9_000.0;
    pub const MARKER_TONE_NEXT: f32 = 3_000.0;

    pub const BIT_TONE_HIGH: f32 = 5_000.0;
    pub const BIT_TONE_LOW: f32 = 1_000.0;

    pub const PULSE_LENGTH_US: Duration = Duration::from_micros(1000);
    pub const PULSE_GAP_US: Duration = Duration::from_micros(100);
}

pub const LP_FILTER: f32 = 18_000.0;
pub const HP_FILTER: f32 = 200.0;
pub const DB_THRESHOLD: f32 = 6.0;
pub const READ_THRESHOLD: f32 = 0.0;
pub const LONG_MARKER_SLOTS: usize = 1;
pub const MIN_TONE_DB: f32 = -40.0;
pub const NEXT_THRESHOLD: f32 = 3.0;
pub const END_ECHO_ALLOWANCE: f32 = 3.0;
pub const MAX_FRAME_BYTES: usize = 4096;
pub const END_BASELINE_SLOTS: usize = 16;
pub const END_JUMP: f32 = 15.0;
pub const END_JUMP_MARGIN: f32 = 10.0;
pub const NEXT_ECHO_ALLOWANCE: f32 = 6.0;
pub const DRIFT_STEP: usize = 1;
pub const CONTEXT_BITS: usize = 3;
