//! Sixteen sine voices driven by notes with identities and per-note expressions.
use ravet_foundation::{
    EventData, NoteExpression, NotePhase, NoteTarget, ParameterId, PrepareError, ProcessBlock,
    ProcessConfig, ProcessStatus, Processor, Tail,
};

/// Output level, 0..1 (default 0.5).
pub const LEVEL: ParameterId = ParameterId(1);
/// Voices; a seventeenth note takes the oldest voice.
pub const VOICES: usize = 16;
/// Attack and release ramps, in seconds.
pub const ATTACK: f64 = 0.005;
pub const RELEASE: f64 = 0.05;

/// One sounding or releasing note.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Voice {
    pub id: u32,
    pub key: u8,
    pub channel: u8,
    /// Note-on velocity, 0..1.
    pub velocity: f64,
    /// Tuning expression, semitones.
    pub tuning: f64,
    /// Pressure expression, 0..1; `None` until the first pressure.
    pub pressure: Option<f64>,
    /// Brightness expression, 0..1: the second harmonic's level.
    pub brightness: f64,
    pub held: bool,
    envelope: f64,
    phase: f64,
    age: u64,
    active: bool,
}

impl Voice {
    /// Frequency in Hz: equal temperament from A4 = 440 Hz, plus tuning.
    pub fn frequency(&self) -> f64 {
        440.0 * 2f64.powf((f64::from(self.key) - 69.0 + self.tuning) / 12.0)
    }
    /// Target level: velocity until the first pressure message, then pressure.
    pub fn level(&self) -> f64 {
        self.pressure.unwrap_or(self.velocity)
    }
}

/// Sine voices: frequency follows key + tuning, level follows velocity then
/// pressure, and brightness mixes in the second harmonic. Notes are matched by
/// identity; expressions without an identity match channel and key.
/// Processing allocates nothing.
#[derive(Default)]
pub struct MpeSynth {
    config: Option<ProcessConfig>,
    level: f64,
    voices: [Voice; VOICES],
    clock: u64,
}

impl MpeSynth {
    pub fn voices(&self) -> &[Voice; VOICES] {
        &self.voices
    }
    fn matches(voice: &Voice, target: NoteTarget) -> bool {
        voice.active
            && target.id.is_none_or(|id| id.0 == voice.id)
            && target.channel.is_none_or(|c| c == voice.channel)
            && target.key.is_none_or(|k| k == voice.key)
    }
    fn apply(&mut self, data: EventData) {
        match data {
            EventData::ParameterValue { id: LEVEL, value } => self.level = f64::from(value),
            EventData::NoteWithId {
                id,
                phase: NotePhase::On,
                channel,
                key,
                velocity,
            } => {
                self.clock += 1;
                let slot = self
                    .voices
                    .iter()
                    .position(|voice| !voice.active)
                    .or_else(|| (0..VOICES).min_by_key(|&index| self.voices[index].age))
                    .unwrap_or(0);
                self.voices[slot] = Voice {
                    id: id.0,
                    key,
                    channel,
                    velocity: f64::from(velocity),
                    held: true,
                    age: self.clock,
                    active: true,
                    ..Voice::default()
                };
            }
            EventData::NoteWithId {
                id,
                phase: NotePhase::Off,
                ..
            } => {
                for voice in &mut self.voices {
                    if voice.active && voice.id == id.0 {
                        voice.held = false;
                    }
                }
            }
            EventData::NoteOffScoped { target, .. } | EventData::NoteChoke { target } => {
                for voice in &mut self.voices {
                    if Self::matches(voice, target) {
                        voice.held = false;
                    }
                }
            }
            EventData::NoteExpression {
                target,
                expression,
                value,
            } => {
                for voice in &mut self.voices {
                    if Self::matches(voice, target) {
                        match expression {
                            NoteExpression::Tuning => voice.tuning = value,
                            NoteExpression::Pressure => voice.pressure = Some(value),
                            NoteExpression::Brightness => voice.brightness = value,
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

impl Processor<f32> for MpeSynth {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        self.config = Some(config);
        self.level = 0.5;
        self.voices = [Voice::default(); VOICES];
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        let Some(config) = self.config else {
            block.clear_outputs();
            return ProcessStatus::Fault(ravet_foundation::ProcessError::NotPrepared);
        };
        if let Err(error) = config.validate_block(block) {
            block.clear_outputs();
            return ProcessStatus::Fault(error);
        }
        let rate = config.sample_rate();
        let attack = 1.0 / (ATTACK * rate);
        let release = 1.0 / (RELEASE * rate);
        let mut next = 0;
        for frame in 0..block.audio.frames() {
            while next < block.events.len() && block.events[next].frame_offset == frame {
                self.apply(block.events[next].data);
                next += 1;
            }
            let mut sample = 0.0;
            for voice in &mut self.voices {
                if !voice.active {
                    continue;
                }
                voice.envelope = if voice.held {
                    (voice.envelope + attack).min(1.0)
                } else {
                    voice.envelope - release
                };
                if voice.envelope <= 0.0 && !voice.held {
                    voice.active = false;
                    continue;
                }
                let tau = core::f64::consts::TAU;
                let tone = (tau * voice.phase).sin()
                    + voice.brightness * 0.5 * (2.0 * tau * voice.phase).sin();
                sample += 0.2 * voice.envelope * voice.level() * tone;
                voice.phase = (voice.phase + voice.frequency() / rate).fract();
            }
            let sample = (sample * self.level) as f32;
            for channel in 0..block.audio.output_channels() {
                if let Some(output) = block.audio.output_mut(channel) {
                    output[frame] = sample;
                }
            }
        }
        while next < block.events.len() {
            self.apply(block.events[next].data);
            next += 1;
        }
        if self.voices.iter().any(|voice| voice.active) {
            ProcessStatus::Continue
        } else {
            ProcessStatus::Silence
        }
    }
    fn reset(&mut self) {
        self.voices = [Voice::default(); VOICES];
    }
    fn deactivate(&mut self) {
        self.config = None;
    }
    fn tail(&self) -> Tail {
        Tail::Samples((RELEASE * self.config.map_or(48_000.0, |c| c.sample_rate())).ceil() as u64)
    }
}
