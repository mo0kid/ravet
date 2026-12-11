//! Note model conversion for the generic exports ([decision 0302]).
//!
//! [`NoteProcessor`] sits between the export's policies and the product's
//! processor. It converts the host's input events to the product's
//! [`NoteModel`] before the processor runs:
//!
//! - [`NoteModel::Midi1`]: nothing changes; events pass through untouched.
//! - [`NoteModel::Expressive`]: MIDI 1, MPE and MIDI 2.0 notes become
//!   [`EventData::NoteWithId`], and per-note data becomes
//!   [`EventData::NoteExpression`] at f64.
//! - [`NoteModel::Midi2`]: MIDI 1 and host notes become MIDI 2.0 channel voice
//!   packets ([`EventData::Ump`], message type 4), using the MIDI 2.0
//!   specification's default translation (M2-104-UM 1.1.2, appendix D).
//!
//! A message that has no counterpart in the product's model is delivered once,
//! unchanged. With [`Product::with_raw_midi`](crate::Product::with_raw_midi), a
//! message that *was* converted is also delivered unchanged, just before the
//! events made from it.
//!
//! Conversion uses storage sized at preparation and never allocates while
//! processing. Converted events share the block's event limit; a block whose
//! conversion would exceed it is rejected like an over-full block.
//!
//! Events the processor generates are converted by [`OutputConverter`] for the
//! format: unchanged for CLAP, which carries every model, and to MIDI 1 (with
//! MPE for per-note expressions) for the native table. SysEx7 packets
//! ([`Product::with_sysex`](crate::Product::with_sysex)) pass through every
//! conversion unchanged.
//!
//! [decision 0302]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0302-expressive-note-models.md
use crate::product::{MpeZones, NoteModel, ResolvedProduct};
use ravet_foundation::{
    AudioBuffer, Event, EventData, EventError, Midi2Kind, Midi2Message, MidiKind, MidiMessage,
    NoteExpression, NoteId, NotePhase, NoteTarget, OutputEvents, PrepareError, ProcessBlock,
    ProcessConfig, ProcessError, ProcessStatus, Processor, Sample, Tail, UmpMidi1, UmpPacket,
};

/// Notes tracked per instance. When more are held, the oldest is forgotten
/// (its later note-off is then delivered without a known identity).
pub const MAXIMUM_HELD_NOTES: usize = 256;

/// Upscale a value with the MIDI 2.0 Min-Center-Max method
/// (M2-104-UM 1.1.2, D.1.3). `source_bits` is less than `target_bits`, which is
/// at most 32.
pub const fn scale_up(value: u32, source_bits: u32, target_bits: u32) -> u32 {
    let scale = target_bits - source_bits;
    let center = 1 << (source_bits - 1);
    let shifted = value << scale;
    if value <= center {
        return shifted;
    }
    let repeat_bits = source_bits - 1;
    let mut repeat = value & ((1 << repeat_bits) - 1);
    if scale > repeat_bits {
        repeat <<= scale - repeat_bits;
    } else {
        repeat >>= repeat_bits - scale;
    }
    let mut result = shifted;
    while repeat != 0 {
        result |= repeat;
        repeat >>= repeat_bits;
    }
    result
}

/// -1..=1 from an unsigned bipolar value with `bits` bits, centred on
/// 2^(bits-1); the centre is exactly 0 and both extremes reach ±1.
fn bipolar(value: u32, bits: u32) -> f64 {
    let center = f64::from(1u32 << (bits - 1));
    let value = f64::from(value) - center;
    if value < 0.0 {
        value / center
    } else {
        value / (center - 1.0)
    }
}

fn unit32(value: u32) -> f64 {
    f64::from(value) / f64::from(u32::MAX)
}

#[derive(Clone, Copy, Default)]
struct Held {
    id: u32,
    channel: u8,
    key: u8,
}

/// Last MPE member channel values, applied to notes that start on the channel.
#[derive(Clone, Copy, Default)]
struct Member {
    tuning: f64,
    pressure: Option<f64>,
    brightness: Option<f64>,
}

/// MIDI 1 registered/non-registered parameter selection and pending data.
#[derive(Clone, Copy)]
struct Rpn {
    registered: bool,
    msb: u8,
    lsb: u8,
    data: Option<u8>,
    /// Data entry received but not yet translated (Midi2 model only).
    pending: bool,
    /// UMP group of the pending data entry.
    group: u8,
}

impl Default for Rpn {
    fn default() -> Self {
        Self {
            registered: true,
            msb: 127,
            lsb: 127,
            data: None,
            pending: false,
            group: 0,
        }
    }
}

/// Converts host note events to one [`NoteModel`]. Owned by the audio thread.
pub struct NoteConverter {
    model: NoteModel,
    raw: bool,
    declared: MpeZones,
    zones: MpeZones,
    held: [Held; MAXIMUM_HELD_NOTES],
    held_count: usize,
    next_id: u32,
    members: [Member; 16],
    /// Per-channel MIDI 2.0 per-note pitch bend range in semitones (RPN 00/07).
    per_note_range: [f64; 16],
    rpn: [Rpn; 16],
    /// Bank select (CC 0, CC 32) per channel for the MIDI 2.0 program change.
    bank: [(Option<u8>, Option<u8>); 16],
    dropped: u64,
}

impl NoteConverter {
    /// A converter for `model` with the product's MPE zones; `raw` also delivers
    /// converted originals.
    pub fn new(model: NoteModel, raw: bool, zones: MpeZones) -> Self {
        let mut converter = Self {
            model,
            raw,
            declared: zones,
            zones,
            held: [Held::default(); MAXIMUM_HELD_NOTES],
            held_count: 0,
            next_id: 0,
            members: [Member::default(); 16],
            per_note_range: [0.0; 16],
            rpn: [Rpn::default(); 16],
            bank: [(None, None); 16],
            dropped: 0,
        };
        converter.reset();
        converter
    }
    /// The converter for a product's declaration.
    pub fn for_product(product: &ResolvedProduct<'_>) -> Self {
        let product = product.product();
        Self::new(product.note_model(), product.raw_midi(), product.mpe())
    }
    pub fn model(&self) -> NoteModel {
        self.model
    }
    /// Forget held notes, MPE configuration from the host, controller state and
    /// the drop count. Identities restart at 0.
    pub fn reset(&mut self) {
        self.zones = self.declared;
        self.held_count = 0;
        self.next_id = 0;
        self.members = [Member::default(); 16];
        self.per_note_range = [f64::from(self.declared.member_bend_range); 16];
        self.rpn = [Rpn::default(); 16];
        self.bank = [(None, None); 16];
        self.dropped = 0;
    }
    /// Messages dropped since the last reset: expressions for unknown notes,
    /// and values the target cannot represent.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
    /// The MPE zones in effect, including configuration from the host.
    pub fn zones(&self) -> MpeZones {
        self.zones
    }

    /// Convert `input` into `output`, returning the number of events written.
    /// Fails when `output` is too small; `output` then holds a partial result.
    pub fn convert(&mut self, input: &[Event], output: &mut [Event]) -> Result<usize, EventError> {
        let mut out = Out {
            events: output,
            count: 0,
            offset: 0,
        };
        for event in input {
            out.offset = event.frame_offset;
            match self.model {
                NoteModel::Midi1 => out.push(event.data)?,
                NoteModel::Expressive => self.expressive(event.data, &mut out)?,
                NoteModel::Midi2 => self.midi2(event.data, &mut out)?,
            }
        }
        if self.model == NoteModel::Midi2 {
            // A data entry without its LSB is translated at the end of the
            // block, as the specification's optional timeout allows.
            for channel in 0..16u8 {
                self.flush_rpn(channel, &mut out)?;
            }
        }
        Ok(out.count)
    }

    // ---- Held notes -------------------------------------------------------

    fn allocate(&mut self) -> u32 {
        loop {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            if !self.held[..self.held_count]
                .iter()
                .any(|held| held.id == id)
            {
                return id;
            }
        }
    }
    fn hold(&mut self, id: u32, channel: u8, key: u8) {
        if self.held_count == MAXIMUM_HELD_NOTES {
            self.held.copy_within(1.., 0);
            self.held_count -= 1;
            self.dropped += 1;
        }
        self.held[self.held_count] = Held { id, channel, key };
        self.held_count += 1;
    }
    fn remove(&mut self, index: usize) -> Held {
        let held = self.held[index];
        self.held.copy_within(index + 1..self.held_count, index);
        self.held_count -= 1;
        held
    }
    /// Release the oldest held note on `channel`/`key`.
    fn release(&mut self, channel: u8, key: u8) -> Option<u32> {
        let index = self.held[..self.held_count]
            .iter()
            .position(|held| held.channel == channel && held.key == key)?;
        Some(self.remove(index).id)
    }
    fn release_matching(&mut self, target: NoteTarget) {
        let mut index = 0;
        while index < self.held_count {
            let held = self.held[index];
            let matches = target.id.is_none_or(|id| id.0 == held.id)
                && target.channel.is_none_or(|channel| channel == held.channel)
                && target.key.is_none_or(|key| key == held.key);
            if matches {
                self.remove(index);
            } else {
                index += 1;
            }
        }
    }
    fn find_id(&self, id: u32) -> Option<Held> {
        self.held[..self.held_count]
            .iter()
            .find(|held| held.id == id)
            .copied()
    }

    // ---- MPE --------------------------------------------------------------

    /// The zone of a member channel: Some(true) lower, Some(false) upper.
    fn member_zone(&self, channel: u8) -> Option<bool> {
        let (lower, upper) = (self.zones.lower_members, self.zones.upper_members);
        if lower > 0 && (1..=lower).contains(&channel) {
            Some(true)
        } else if upper > 0 && (15 - upper..=14).contains(&channel) {
            Some(false)
        } else {
            None
        }
    }
    fn configure_zone(&mut self, master: u8, members: u8) {
        let members = members.min(15);
        let mut zones = self.zones;
        if master == 0 {
            zones.lower_members = members;
            if zones.upper_members > 0 && members + zones.upper_members > 14 {
                zones.upper_members = 14u8.saturating_sub(members);
            }
        } else {
            zones.upper_members = members;
            if zones.lower_members > 0 && members + zones.lower_members > 14 {
                zones.lower_members = 14u8.saturating_sub(members);
            }
        }
        zones.member_bend_range = self.declared.member_bend_range;
        zones.master_bend_range = self.declared.master_bend_range;
        self.zones = zones;
        self.members = [Member::default(); 16];
    }
    /// Apply a registered parameter (MPE configuration or bend ranges).
    /// `semitones` is the coarse value; `exact` the full per-note range.
    fn registered(&mut self, channel: u8, msb: u8, lsb: u8, semitones: u8, exact: f64) {
        match (msb, lsb) {
            (0, 6) if channel == 0 || channel == 15 => self.configure_zone(channel, semitones),
            (0, 0) if semitones <= 96 => {
                if channel == 0 || channel == 15 {
                    self.zones.master_bend_range = semitones;
                } else if self.member_zone(channel).is_some() {
                    self.zones.member_bend_range = semitones;
                }
            }
            (0, 7) if exact <= 96.0 => self.per_note_range[usize::from(channel)] = exact,
            _ => {}
        }
    }
    /// Track CC 101/100/6 for MPE configuration (Expressive model).
    fn track_rpn(&mut self, channel: u8, controller: u8, value: u8) {
        let state = &mut self.rpn[usize::from(channel)];
        match controller {
            101 | 100 => {
                if !state.registered {
                    *state = Rpn::default();
                }
                if controller == 101 {
                    state.msb = value;
                } else {
                    state.lsb = value;
                }
            }
            98 | 99 => {
                *state = Rpn::default();
                state.registered = false;
            }
            6 if state.registered && (state.msb, state.lsb) != (127, 127) => {
                let (msb, lsb) = (state.msb, state.lsb);
                self.registered(channel, msb, lsb, value, f64::from(value));
            }
            _ => {}
        }
    }
    /// Send `expression` = `value` to every held note on `channel`.
    fn channel_expression(
        &mut self,
        channel: u8,
        expression: NoteExpression,
        value: f64,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        for &held in &self.held[..self.held_count] {
            if held.channel == channel {
                out.push(expression_event(held, expression, value))?;
            }
        }
        Ok(())
    }
    fn key_expression(
        &mut self,
        channel: u8,
        key: u8,
        expression: NoteExpression,
        value: f64,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        let mut found = false;
        for &held in &self.held[..self.held_count] {
            if held.channel == channel && held.key == key {
                out.push(expression_event(held, expression, value))?;
                found = true;
            }
        }
        if !found {
            self.dropped += 1;
        }
        Ok(())
    }
    fn start(
        &mut self,
        channel: u8,
        key: u8,
        velocity: f32,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        let id = self.allocate();
        self.hold(id, channel, key);
        out.push(EventData::NoteWithId {
            id: NoteId(id),
            phase: NotePhase::On,
            channel,
            key,
            velocity,
        })?;
        if self.member_zone(channel).is_some() {
            let member = self.members[usize::from(channel)];
            let held = Held { id, channel, key };
            if member.tuning != 0.0 {
                out.push(expression_event(
                    held,
                    NoteExpression::Tuning,
                    member.tuning,
                ))?;
            }
            if let Some(pressure) = member.pressure {
                out.push(expression_event(held, NoteExpression::Pressure, pressure))?;
            }
            if let Some(brightness) = member.brightness {
                out.push(expression_event(
                    held,
                    NoteExpression::Brightness,
                    brightness,
                ))?;
            }
        }
        Ok(())
    }
    fn stop(
        &mut self,
        channel: u8,
        key: u8,
        velocity: f32,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        match self.release(channel, key) {
            Some(id) => out.push(EventData::NoteWithId {
                id: NoteId(id),
                phase: NotePhase::Off,
                channel,
                key,
                velocity,
            }),
            None => {
                self.dropped += 1;
                Ok(())
            }
        }
    }

    // ---- Expressive model -------------------------------------------------

    fn expressive(&mut self, data: EventData, out: &mut Out<'_>) -> Result<(), EventError> {
        match data {
            EventData::NoteOn {
                channel,
                key,
                velocity,
            } => self.start(channel, key, velocity, out),
            EventData::NoteOff {
                channel,
                key,
                velocity,
            } => self.stop(channel, key, velocity, out),
            EventData::NoteWithId {
                id,
                phase,
                channel,
                key,
                ..
            } => {
                match phase {
                    NotePhase::On => self.hold(id.0, channel, key),
                    NotePhase::Off => {
                        if let Some(index) = self.held[..self.held_count]
                            .iter()
                            .position(|h| h.id == id.0)
                        {
                            self.remove(index);
                        }
                    }
                }
                out.push(data)
            }
            EventData::NoteOffScoped { target, .. } | EventData::NoteChoke { target } => {
                self.release_matching(target);
                out.push(data)
            }
            EventData::Midi(message) => self.expressive_midi1(message, data, out),
            EventData::Ump(packet) => self.expressive_ump(packet, data, out),
            _ => out.push(data),
        }
    }
    fn expressive_midi1(
        &mut self,
        message: MidiMessage,
        original: EventData,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        let member = |this: &Self, channel| this.member_zone(channel);
        let converted = match message.kind() {
            MidiKind::NoteOn { .. } | MidiKind::NoteOff { .. } | MidiKind::PolyPressure { .. } => {
                true
            }
            MidiKind::ChannelPressure { channel, .. } | MidiKind::PitchBend { channel, .. } => {
                member(self, channel).is_some()
            }
            MidiKind::ControlChange {
                channel,
                controller: 74,
                ..
            } => member(self, channel).is_some(),
            _ => false,
        };
        if !converted {
            if let MidiKind::ControlChange {
                channel,
                controller,
                value,
            } = message.kind()
            {
                self.track_rpn(channel, controller, value);
            }
            return out.push(original);
        }
        if self.raw {
            out.push(original)?;
        }
        match message.kind() {
            MidiKind::NoteOn {
                channel,
                key,
                velocity,
            } => self.start(channel, key, f32::from(velocity) / 127.0, out),
            // A note-on with velocity 0 is a note-off with the default release
            // velocity, 64.
            MidiKind::NoteOff { channel, key, .. } if is_note_on(message) => {
                self.stop(channel, key, 64.0 / 127.0, out)
            }
            MidiKind::NoteOff {
                channel,
                key,
                velocity,
            } => self.stop(channel, key, f32::from(velocity) / 127.0, out),
            MidiKind::PolyPressure {
                channel,
                key,
                pressure,
            } => {
                let value = f64::from(pressure) / 127.0;
                self.key_expression(channel, key, NoteExpression::Pressure, value, out)
            }
            MidiKind::ChannelPressure { channel, pressure } => {
                let value = f64::from(pressure) / 127.0;
                self.members[usize::from(channel)].pressure = Some(value);
                self.channel_expression(channel, NoteExpression::Pressure, value, out)
            }
            MidiKind::PitchBend { channel, value } => {
                let tuning =
                    bipolar(u32::from(value), 14) * f64::from(self.zones.member_bend_range);
                self.members[usize::from(channel)].tuning = tuning;
                self.channel_expression(channel, NoteExpression::Tuning, tuning, out)
            }
            MidiKind::ControlChange { channel, value, .. } => {
                let value = f64::from(value) / 127.0;
                self.members[usize::from(channel)].brightness = Some(value);
                self.channel_expression(channel, NoteExpression::Brightness, value, out)
            }
            _ => Ok(()),
        }
    }
    fn expressive_ump(
        &mut self,
        packet: UmpPacket,
        original: EventData,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        // MIDI 1 channel voice in UMP (message type 2) follows the MIDI 1 rules.
        if packet.message_type() == 2
            && let Ok(midi) = UmpMidi1::from_packet(packet)
            && midi.group() == 0
        {
            return self.expressive_midi1(midi.message(), original, out);
        }
        let Ok(message) = Midi2Message::from_packet(packet) else {
            return out.push(original);
        };
        let channel = message.channel();
        let member = self.member_zone(channel).is_some();
        let converted = message.group() == 0
            && match message.kind() {
                Midi2Kind::NoteOn { .. }
                | Midi2Kind::NoteOff { .. }
                | Midi2Kind::PerNotePitchBend { .. }
                | Midi2Kind::PolyPressure { .. } => true,
                Midi2Kind::PerNoteController {
                    registered, index, ..
                } => registered && per_note_expression(index).is_some(),
                Midi2Kind::ChannelPressure { .. } | Midi2Kind::PitchBend { .. } => member,
                Midi2Kind::ControlChange { controller, .. } => member && controller == 74,
                _ => false,
            };
        if !converted {
            if message.group() == 0
                && let Midi2Kind::Controller {
                    registered: true,
                    bank,
                    index,
                    value,
                } = message.kind()
            {
                let semitones = (value >> 25) as u8;
                let exact = f64::from(value) / f64::from(1u32 << 25);
                self.registered(channel, bank, index, semitones, exact);
            }
            return out.push(original);
        }
        if self.raw {
            out.push(original)?;
        }
        match message.kind() {
            Midi2Kind::NoteOn { key, velocity, .. } => {
                self.start(channel, key, f32::from(velocity) / 65535.0, out)
            }
            Midi2Kind::NoteOff { key, velocity, .. } => {
                self.stop(channel, key, f32::from(velocity) / 65535.0, out)
            }
            Midi2Kind::PerNotePitchBend { key, value } => {
                let tuning = bipolar(value, 32) * self.per_note_range[usize::from(channel)];
                self.key_expression(channel, key, NoteExpression::Tuning, tuning, out)
            }
            Midi2Kind::PolyPressure { key, value } => {
                self.key_expression(channel, key, NoteExpression::Pressure, unit32(value), out)
            }
            Midi2Kind::PerNoteController {
                key, index, value, ..
            } => {
                let Some(expression) = per_note_expression(index) else {
                    return Ok(());
                };
                self.key_expression(channel, key, expression, unit32(value), out)
            }
            Midi2Kind::ChannelPressure { value } => {
                let value = unit32(value);
                self.members[usize::from(channel)].pressure = Some(value);
                self.channel_expression(channel, NoteExpression::Pressure, value, out)
            }
            Midi2Kind::PitchBend { value } => {
                let tuning = bipolar(value, 32) * f64::from(self.zones.member_bend_range);
                self.members[usize::from(channel)].tuning = tuning;
                self.channel_expression(channel, NoteExpression::Tuning, tuning, out)
            }
            Midi2Kind::ControlChange { value, .. } => {
                let value = unit32(value);
                self.members[usize::from(channel)].brightness = Some(value);
                self.channel_expression(channel, NoteExpression::Brightness, value, out)
            }
            _ => Ok(()),
        }
    }

    // ---- MIDI 2.0 model ---------------------------------------------------

    fn midi2(&mut self, data: EventData, out: &mut Out<'_>) -> Result<(), EventError> {
        match data {
            EventData::Midi(message) => self.translate_midi1(0, message, data, out),
            EventData::Ump(packet) if packet.message_type() == 2 => {
                match UmpMidi1::from_packet(packet) {
                    Ok(midi) => self.translate_midi1(midi.group(), midi.message(), data, out),
                    Err(_) => out.push(data),
                }
            }
            EventData::NoteOn {
                channel,
                key,
                velocity,
            } => {
                if self.raw {
                    out.push(data)?;
                }
                let id = self.allocate();
                self.hold(id, channel, key);
                out.push_midi2(
                    channel,
                    Midi2Kind::NoteOn {
                        key,
                        velocity: velocity16(velocity),
                        attribute_type: 0,
                        attribute: 0,
                    },
                )
            }
            EventData::NoteOff {
                channel,
                key,
                velocity,
            } => {
                if self.raw {
                    out.push(data)?;
                }
                self.release(channel, key);
                out.push_midi2(channel, note_off(key, velocity16(velocity)))
            }
            EventData::NoteWithId {
                id,
                phase,
                channel,
                key,
                velocity,
            } => {
                if self.raw {
                    out.push(data)?;
                }
                let velocity = velocity16(velocity);
                match phase {
                    NotePhase::On => {
                        self.hold(id.0, channel, key);
                        out.push_midi2(
                            channel,
                            Midi2Kind::NoteOn {
                                key,
                                velocity,
                                attribute_type: 0,
                                attribute: 0,
                            },
                        )
                    }
                    NotePhase::Off => {
                        if let Some(index) = self.held[..self.held_count]
                            .iter()
                            .position(|h| h.id == id.0)
                        {
                            self.remove(index);
                        }
                        out.push_midi2(channel, note_off(key, velocity))
                    }
                }
            }
            EventData::NoteOffScoped { target, velocity } => {
                let Some((channel, key)) = self.resolve(target) else {
                    return out.push(data);
                };
                if self.raw {
                    out.push(data)?;
                }
                self.release_matching(target);
                out.push_midi2(channel, note_off(key, velocity16(velocity)))
            }
            EventData::NoteExpression {
                target,
                expression,
                value,
            } => {
                let Some((channel, key)) = self.resolve(target) else {
                    self.dropped += 1;
                    return Ok(());
                };
                let kind = match expression {
                    NoteExpression::Tuning => {
                        let range = self.per_note_range[usize::from(channel)];
                        if range <= 0.0 || value.abs() > range {
                            self.dropped += 1;
                            return Ok(());
                        }
                        let center = f64::from(0x8000_0000u32);
                        let offset =
                            value / range * if value < 0.0 { center } else { center - 1.0 };
                        Midi2Kind::PerNotePitchBend {
                            key,
                            value: (center + offset).round() as u32,
                        }
                    }
                    NoteExpression::Pressure => Midi2Kind::PolyPressure {
                        key,
                        value: (value * f64::from(u32::MAX)).round() as u32,
                    },
                    NoteExpression::Volume => {
                        // MIDI volume has no defined gain law; not represented.
                        self.dropped += 1;
                        return Ok(());
                    }
                    other => Midi2Kind::PerNoteController {
                        registered: true,
                        key,
                        index: expression_controller(other),
                        value: (value * f64::from(u32::MAX)).round() as u32,
                    },
                };
                if self.raw {
                    out.push(data)?;
                }
                out.push_midi2(channel, kind)
            }
            _ => out.push(data),
        }
    }
    /// Channel and key of a note target: explicit fields, else a held identity.
    fn resolve(&self, target: NoteTarget) -> Option<(u8, u8)> {
        if let (Some(channel), Some(key)) = (target.channel, target.key) {
            return Some((channel, key));
        }
        let held = self.find_id(target.id?.0)?;
        Some((held.channel, held.key))
    }
    fn translate_midi1(
        &mut self,
        group: u8,
        message: MidiMessage,
        original: EventData,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        let push = |out: &mut Out<'_>, channel: u8, kind: Midi2Kind| match Midi2Message::new(
            group, channel, kind,
        ) {
            Ok(message) => out.push(EventData::Ump(message.packet())),
            Err(_) => Ok(()),
        };
        if self.raw {
            out.push(original)?;
        }
        match message.kind() {
            MidiKind::NoteOn {
                channel,
                key,
                velocity,
            } => push(
                out,
                channel,
                Midi2Kind::NoteOn {
                    key,
                    velocity: scale_up(u32::from(velocity), 7, 16) as u16,
                    attribute_type: 0,
                    attribute: 0,
                },
            ),
            // A MIDI 1 Note On with velocity 0 is a Note Off with velocity 0x8000 (D.3.1).
            MidiKind::NoteOff { channel, key, .. } if is_note_on(message) => {
                push(out, channel, note_off(key, 0x8000))
            }
            MidiKind::NoteOff {
                channel,
                key,
                velocity,
            } => push(
                out,
                channel,
                note_off(key, scale_up(u32::from(velocity), 7, 16) as u16),
            ),
            MidiKind::PolyPressure {
                channel,
                key,
                pressure,
            } => push(
                out,
                channel,
                Midi2Kind::PolyPressure {
                    key,
                    value: scale_up(u32::from(pressure), 7, 32),
                },
            ),
            MidiKind::ChannelPressure { channel, pressure } => push(
                out,
                channel,
                Midi2Kind::ChannelPressure {
                    value: scale_up(u32::from(pressure), 7, 32),
                },
            ),
            MidiKind::PitchBend { channel, value } => push(
                out,
                channel,
                Midi2Kind::PitchBend {
                    value: scale_up(u32::from(value), 14, 32),
                },
            ),
            MidiKind::ProgramChange { channel, program } => {
                let bank = match self.bank[usize::from(channel)] {
                    (Some(msb), lsb) => Some((msb, lsb.unwrap_or(0))),
                    _ => None,
                };
                push(out, channel, Midi2Kind::ProgramChange { program, bank })
            }
            MidiKind::ControlChange {
                channel,
                controller,
                value,
            } => self.translate_controller(group, channel, controller, value, out),
            // System messages keep their MIDI 1 form in UMP (message type 1).
            _ => match UmpMidi1::new(group, message) {
                Ok(midi) => out.push(EventData::Ump(midi.packet())),
                Err(_) => Ok(()),
            },
        }
    }
    /// Control changes, with bank select and RPN/NRPN sequences (D.3.3, D.3.4).
    fn translate_controller(
        &mut self,
        group: u8,
        channel: u8,
        controller: u8,
        value: u8,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        let index = usize::from(channel);
        match controller {
            0 => self.bank[index].0 = Some(value),
            32 => self.bank[index].1 = Some(value),
            98..=101 => {
                self.flush_rpn(channel, out)?;
                let state = &mut self.rpn[index];
                let registered = controller >= 100;
                if state.registered != registered {
                    *state = Rpn {
                        registered,
                        ..Rpn::default()
                    };
                }
                if controller == 101 || controller == 99 {
                    state.msb = value;
                } else {
                    state.lsb = value;
                }
                state.data = None;
            }
            6 => {
                self.flush_rpn(channel, out)?;
                let state = &mut self.rpn[index];
                if (state.msb, state.lsb) != (127, 127) {
                    state.data = Some(value);
                    state.pending = true;
                    state.group = group;
                }
            }
            38 => {
                let state = self.rpn[index];
                if let Some(msb) = state.data.filter(|_| state.pending) {
                    self.rpn[index].pending = false;
                    self.send_rpn(group, channel, state, msb, value, out)?;
                }
            }
            _ => {
                let kind = Midi2Kind::ControlChange {
                    controller,
                    value: scale_up(u32::from(value), 7, 32),
                };
                if let Ok(message) = Midi2Message::new(group, channel, kind) {
                    out.push(EventData::Ump(message.packet()))?;
                }
            }
        }
        Ok(())
    }
    /// Translate a data entry still waiting for its LSB, with LSB 0.
    fn flush_rpn(&mut self, channel: u8, out: &mut Out<'_>) -> Result<(), EventError> {
        let state = self.rpn[usize::from(channel)];
        if let Some(msb) = state.data.filter(|_| state.pending) {
            self.rpn[usize::from(channel)].pending = false;
            self.send_rpn(state.group, channel, state, msb, 0, out)?;
        }
        Ok(())
    }
    fn send_rpn(
        &self,
        group: u8,
        channel: u8,
        state: Rpn,
        msb: u8,
        lsb: u8,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        let value = scale_up(u32::from(msb) << 7 | u32::from(lsb), 14, 32);
        let kind = Midi2Kind::Controller {
            registered: state.registered,
            bank: state.msb,
            index: state.lsb,
            value,
        };
        match Midi2Message::new(group, channel, kind) {
            Ok(message) => out.push(EventData::Ump(message.packet())),
            Err(_) => Ok(()),
        }
    }
}

/// The standard expression of a registered per-note controller, which mirror
/// the MIDI 1 control change numbers (M2-104-UM 1.1.2, appendix A).
fn per_note_expression(index: u8) -> Option<NoteExpression> {
    Some(match index {
        10 => NoteExpression::Pan,
        11 => NoteExpression::Expression,
        74 => NoteExpression::Brightness,
        77 => NoteExpression::Vibrato,
        _ => return None,
    })
}

fn expression_controller(expression: NoteExpression) -> u8 {
    match expression {
        NoteExpression::Pan => 10,
        NoteExpression::Expression => 11,
        NoteExpression::Brightness => 74,
        NoteExpression::Vibrato => 77,
        // Handled before: tuning, pressure and volume have no controller here.
        NoteExpression::Tuning | NoteExpression::Pressure | NoteExpression::Volume => 0,
    }
}

fn expression_event(held: Held, expression: NoteExpression, value: f64) -> EventData {
    EventData::NoteExpression {
        target: NoteTarget {
            channel: Some(held.channel),
            key: Some(held.key),
            id: Some(NoteId(held.id)),
        },
        expression,
        value,
    }
}

/// A note-on status, which [`MidiMessage::kind`] reports as a note-off when its
/// velocity is 0.
fn is_note_on(message: MidiMessage) -> bool {
    message.as_bytes()[0] & 0xf0 == 0x90
}

fn velocity16(velocity: f32) -> u16 {
    (f64::from(velocity) * 65535.0).round() as u16
}

fn note_off(key: u8, velocity: u16) -> Midi2Kind {
    Midi2Kind::NoteOff {
        key,
        velocity,
        attribute_type: 0,
        attribute: 0,
    }
}

struct Out<'a> {
    events: &'a mut [Event],
    count: usize,
    offset: usize,
}

impl Out<'_> {
    fn push(&mut self, data: EventData) -> Result<(), EventError> {
        let slot = self.events.get_mut(self.count).ok_or(EventError::TooMany {
            count: self.count + 1,
            maximum: self.count,
        })?;
        *slot = Event {
            frame_offset: self.offset,
            data,
        };
        self.count += 1;
        Ok(())
    }
    fn push_midi(&mut self, bytes: &[u8]) -> Result<(), EventError> {
        match MidiMessage::from_bytes(bytes) {
            Ok(message) => self.push(EventData::Midi(message)),
            // Unreachable for the fixed status bytes and 7-bit data built here.
            Err(_) => Ok(()),
        }
    }
    fn push_midi2(&mut self, channel: u8, kind: Midi2Kind) -> Result<(), EventError> {
        match Midi2Message::new(0, channel, kind) {
            Ok(message) => self.push(EventData::Ump(message.packet())),
            Err(_) => Ok(()),
        }
    }
}

/// Where a product's generated note events go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteOutput {
    /// The format carries the product's model natively (CLAP): events pass
    /// through unchanged.
    Native,
    /// The format carries MIDI 1 only (the native table's default, used by
    /// AAX, LV2 and AUv2 without an event-list callback): notes, expressions
    /// and MIDI 2.0 are converted to MIDI 1, with MPE member channels for
    /// per-note expressions.
    Midi1,
    /// The format carries notes with identities and per-note expressions but
    /// no UMP (VST3): MIDI 1 and MIDI 2.0 notes become notes with identities,
    /// per-note data becomes expressions (pressure scoped to channel, key and
    /// identity; the others to the identity alone), and scoped note-offs and
    /// chokes become note-offs. Unconverted MIDI 1 stays MIDI 1.
    NoteEvents,
    /// The format carries UMP (AUv2 MIDI event lists for MIDI 2.0 products):
    /// notes and expressions become MIDI 2.0 channel voice messages, and MIDI 1
    /// is translated by the MIDI 2.0 default translation; system messages stay
    /// MIDI 1 UMP (message type 1).
    Ump,
}

#[derive(Clone, Copy, Default)]
struct Sounding {
    id: u32,
    /// Output channel, which may differ from the product's channel under MPE.
    channel: u8,
    key: u8,
}

/// Converts a product's generated note events for a [`NoteOutput`].
///
/// To MIDI 1:
/// - Notes with identities become note on/off. With MPE zones, each note-on
///   gets a member channel of the lower zone (or the upper zone when only it
///   is declared): a free one used longest ago, else the one used longest ago.
///   The MPE configuration message for the declared zones is sent first after
///   preparation or reset.
/// - Expressions for a note on a member channel become channel messages: tuning
///   becomes pitch bend over the member bend range, pressure channel pressure,
///   brightness CC 74, pan CC 10, expression CC 11 and vibrato CC 77. Elsewhere
///   only pressure is representable, as poly pressure.
/// - MIDI 2.0 messages follow the specification's default translation
///   (M2-104-UM 1.1.2, D.2): values keep their high bits, a velocity that
///   becomes 0 is sent as 1, a registered or assignable controller becomes a
///   four-message RPN or NRPN, and a program change with bank becomes bank
///   select MSB, LSB and program change.
/// - Velocities round to the nearest step; a note-on never rounds to 0.
///
/// What MIDI 1 cannot carry (volume, tuning beyond the range, per-note MIDI 2.0
/// messages, expressions for notes that are not sounding) is dropped and
/// counted. Note-end notifications are for CLAP hosts and are dropped silently.
pub struct OutputConverter {
    model: NoteModel,
    target: NoteOutput,
    zones: MpeZones,
    sounding: [Sounding; MAXIMUM_HELD_NOTES],
    count: usize,
    used: [u64; 16],
    clock: u64,
    announce: bool,
    dropped: u64,
    /// The model conversion before [`NoteOutput::NoteEvents`] and
    /// [`NoteOutput::Ump`] output: expressive and MIDI 2.0 respectively.
    decoder: Option<Box<NoteConverter>>,
    /// Decoded events of the current block, sized by [`OutputConverter::prepare`].
    scratch: Vec<Event>,
}

impl OutputConverter {
    pub fn new(model: NoteModel, zones: MpeZones, target: NoteOutput) -> Self {
        let mut converter = Self {
            model,
            target,
            zones,
            sounding: [Sounding::default(); MAXIMUM_HELD_NOTES],
            count: 0,
            used: [0; 16],
            clock: 0,
            announce: true,
            dropped: 0,
            decoder: None,
            scratch: Vec::new(),
        };
        converter.set_target(target);
        converter
    }
    /// Choose the output target; allocates, so call on a control thread
    /// before [`OutputConverter::prepare`].
    pub fn set_target(&mut self, target: NoteOutput) {
        self.target = target;
        self.decoder = match target {
            NoteOutput::NoteEvents => Some(Box::new(NoteConverter::new(
                NoteModel::Expressive,
                false,
                self.zones,
            ))),
            NoteOutput::Ump => Some(Box::new(NoteConverter::new(
                NoteModel::Midi2,
                false,
                self.zones,
            ))),
            NoteOutput::Native | NoteOutput::Midi1 => None,
        };
        self.reset();
    }
    pub fn target(&self) -> NoteOutput {
        self.target
    }
    /// Size the decoding storage for at most `capacity` generated events per
    /// block; allocates, so call on a control thread.
    pub fn prepare(&mut self, capacity: usize) {
        let empty = Event {
            frame_offset: 0,
            data: EventData::NoteChoke {
                target: NoteTarget::default(),
            },
        };
        self.scratch = if self.decoder.is_some() {
            vec![empty; capacity]
        } else {
            Vec::new()
        };
    }
    /// Whether events pass through unchanged.
    pub fn passes_through(&self) -> bool {
        self.model == NoteModel::Midi1 || self.target == NoteOutput::Native
    }
    /// Forget sounding notes and the drop count; the MPE configuration is sent
    /// again before the next output.
    pub fn reset(&mut self) {
        self.count = 0;
        self.used = [0; 16];
        self.clock = 0;
        self.announce = true;
        self.dropped = 0;
        if let Some(decoder) = &mut self.decoder {
            decoder.reset();
        }
    }
    /// Generated events dropped since the last reset.
    pub fn dropped(&self) -> u64 {
        self.dropped + self.decoder.as_ref().map_or(0, |decoder| decoder.dropped())
    }

    /// Convert `input` into `output`, returning the number of events written.
    pub fn convert(&mut self, input: &[Event], output: &mut [Event]) -> Result<usize, EventError> {
        let mut out = Out {
            events: output,
            count: 0,
            offset: 0,
        };
        if self.passes_through() {
            for event in input {
                out.offset = event.frame_offset;
                out.push(event.data)?;
            }
            return Ok(out.count);
        }
        if let Some(mut decoder) = self.decoder.take() {
            let mut scratch = core::mem::take(&mut self.scratch);
            let result = decoder.convert(input, &mut scratch).and_then(|count| {
                for event in &scratch[..count] {
                    out.offset = event.frame_offset;
                    match self.target {
                        NoteOutput::NoteEvents => self.note_event(event.data, &mut out)?,
                        _ => self.ump_event(event.data, &mut out)?,
                    }
                }
                Ok(out.count)
            });
            self.scratch = scratch;
            self.decoder = Some(decoder);
            return result;
        }
        if self.announce && !input.is_empty() {
            self.announce = false;
            if self.model == NoteModel::Expressive {
                out.offset = input[0].frame_offset;
                for (master, members) in [
                    (0u8, self.zones.lower_members),
                    (15, self.zones.upper_members),
                ] {
                    if members > 0 {
                        for (controller, value) in [(101, 0), (100, 6), (6, members)] {
                            out.push_midi(&[0xb0 | master, controller, value])?;
                        }
                    }
                }
            }
        }
        for event in input {
            out.offset = event.frame_offset;
            self.convert_one(event.data, &mut out)?;
        }
        Ok(out.count)
    }

    /// Output member channels: the lower zone's, else the upper zone's, else none.
    /// [`NoteOutput::NoteEvents`] after expressive decoding.
    fn note_event(&mut self, data: EventData, out: &mut Out<'_>) -> Result<(), EventError> {
        match data {
            EventData::NoteWithId {
                id,
                phase,
                channel,
                key,
                ..
            } => {
                match phase {
                    NotePhase::On => self.sound(Sounding {
                        id: id.0,
                        channel,
                        key,
                    }),
                    NotePhase::Off => {
                        if let Some(index) = self.sounding[..self.count]
                            .iter()
                            .position(|s| s.id == id.0)
                        {
                            self.sounding.copy_within(index + 1..self.count, index);
                            self.count -= 1;
                        }
                    }
                }
                out.push(data)
            }
            EventData::NoteExpression {
                target,
                expression,
                value,
            } => {
                let mut found = false;
                for &note in &self.sounding[..self.count] {
                    if Self::matches(note, target) {
                        found = true;
                        // VST3 carries pressure as poly pressure (channel and key)
                        // and the other expressions by note identity alone.
                        let scope = if expression == NoteExpression::Pressure {
                            NoteTarget {
                                channel: Some(note.channel),
                                key: Some(note.key),
                                id: Some(NoteId(note.id)),
                            }
                        } else {
                            NoteTarget {
                                id: Some(NoteId(note.id)),
                                ..NoteTarget::default()
                            }
                        };
                        out.push(EventData::NoteExpression {
                            target: scope,
                            expression,
                            value,
                        })?;
                    }
                }
                if !found {
                    self.dropped += 1;
                }
                Ok(())
            }
            EventData::NoteOffScoped { target, velocity } => self.end_notes(target, velocity, out),
            EventData::NoteChoke { target } => self.end_notes(target, 0.0, out),
            EventData::NoteEnd { .. } => Ok(()),
            // SysEx stays as SysEx7 packets; the adapter sends whole messages.
            EventData::Ump(packet) if packet.message_type() == 3 => out.push(data),
            // MIDI 2.0 left unconverted (per-note controllers): no VST3 form.
            EventData::Ump(_) => {
                self.dropped += 1;
                Ok(())
            }
            _ => out.push(data),
        }
    }
    fn end_notes(
        &mut self,
        target: NoteTarget,
        velocity: f32,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        let mut index = 0;
        while index < self.count {
            let note = self.sounding[index];
            if Self::matches(note, target) {
                self.sounding.copy_within(index + 1..self.count, index);
                self.count -= 1;
                out.push(EventData::NoteWithId {
                    id: NoteId(note.id),
                    phase: NotePhase::Off,
                    channel: note.channel,
                    key: note.key,
                    velocity,
                })?;
            } else {
                index += 1;
            }
        }
        Ok(())
    }
    /// [`NoteOutput::Ump`] after MIDI 2.0 decoding.
    fn ump_event(&mut self, data: EventData, out: &mut Out<'_>) -> Result<(), EventError> {
        match data {
            EventData::Ump(_) => out.push(data),
            EventData::Midi(message) => match UmpMidi1::new(0, message) {
                Ok(midi) => out.push(EventData::Ump(midi.packet())),
                Err(_) => {
                    self.dropped += 1;
                    Ok(())
                }
            },
            EventData::NoteEnd { .. } => Ok(()),
            // Notes and expressions the decoder could not resolve.
            EventData::NoteWithId { .. }
            | EventData::NoteOn { .. }
            | EventData::NoteOff { .. }
            | EventData::NoteOffScoped { .. }
            | EventData::NoteChoke { .. }
            | EventData::NoteExpression { .. } => {
                self.dropped += 1;
                Ok(())
            }
            _ => out.push(data),
        }
    }

    fn member_channels(&self) -> core::ops::Range<u8> {
        if self.zones.lower_members > 0 {
            1..self.zones.lower_members + 1
        } else if self.zones.upper_members > 0 {
            15 - self.zones.upper_members..15
        } else {
            0..0
        }
    }
    fn is_member(&self, channel: u8) -> bool {
        self.member_channels().contains(&channel)
    }
    fn allocate(&mut self, channel: u8) -> u8 {
        let members = self.member_channels();
        if members.is_empty() {
            return channel;
        }
        let busy = |c: u8| self.sounding[..self.count].iter().any(|s| s.channel == c);
        let oldest = |free: bool| {
            members
                .clone()
                .filter(|c| !free || !busy(*c))
                .min_by_key(|c| self.used[usize::from(*c)])
        };
        let chosen = oldest(true).or_else(|| oldest(false)).unwrap_or(channel);
        self.clock += 1;
        self.used[usize::from(chosen)] = self.clock;
        chosen
    }
    fn sound(&mut self, note: Sounding) {
        if self.count == MAXIMUM_HELD_NOTES {
            self.sounding.copy_within(1.., 0);
            self.count -= 1;
            self.dropped += 1;
        }
        self.sounding[self.count] = note;
        self.count += 1;
    }
    fn matches(note: Sounding, target: NoteTarget) -> bool {
        target.id.is_none_or(|id| id.0 == note.id)
            && (target.id.is_some() || target.key.is_none_or(|key| key == note.key))
            && (target.id.is_some() || target.channel.is_none_or(|c| c == note.channel))
    }

    fn convert_one(&mut self, data: EventData, out: &mut Out<'_>) -> Result<(), EventError> {
        match data {
            EventData::NoteWithId {
                id,
                phase: NotePhase::On,
                channel,
                key,
                velocity,
            } => {
                let channel = self.allocate(channel);
                self.sound(Sounding {
                    id: id.0,
                    channel,
                    key,
                });
                out.push_midi(&[0x90 | channel, key, velocity7(velocity, true)])
            }
            EventData::NoteWithId {
                id,
                phase: NotePhase::Off,
                channel,
                key,
                velocity,
            } => {
                let index = self.sounding[..self.count]
                    .iter()
                    .position(|s| s.id == id.0);
                let channel = match index {
                    Some(index) => {
                        let note = self.sounding[index];
                        self.sounding.copy_within(index + 1..self.count, index);
                        self.count -= 1;
                        note.channel
                    }
                    None => channel,
                };
                out.push_midi(&[0x80 | channel, key, velocity7(velocity, false)])
            }
            EventData::NoteOn {
                channel,
                key,
                velocity,
            } => out.push_midi(&[0x90 | channel, key, velocity7(velocity, true)]),
            EventData::NoteOff {
                channel,
                key,
                velocity,
            } => out.push_midi(&[0x80 | channel, key, velocity7(velocity, false)]),
            EventData::NoteOffScoped { target, velocity } => {
                self.release(target, velocity7(velocity, false), out)
            }
            EventData::NoteChoke { target } => self.release(target, 0, out),
            EventData::NoteEnd { .. } => Ok(()),
            EventData::NoteExpression {
                target,
                expression,
                value,
            } => {
                let mut found = false;
                for index in 0..self.count {
                    let note = self.sounding[index];
                    if Self::matches(note, target) {
                        found = true;
                        self.expression(note, expression, value, out)?;
                    }
                }
                if !found {
                    self.dropped += 1;
                }
                Ok(())
            }
            EventData::Ump(packet) => self.translate_ump(packet, out),
            _ => out.push(data),
        }
    }
    fn release(
        &mut self,
        target: NoteTarget,
        velocity: u8,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        let mut index = 0;
        while index < self.count {
            let note = self.sounding[index];
            if Self::matches(note, target) {
                self.sounding.copy_within(index + 1..self.count, index);
                self.count -= 1;
                out.push_midi(&[0x80 | note.channel, note.key, velocity])?;
            } else {
                index += 1;
            }
        }
        Ok(())
    }
    fn expression(
        &mut self,
        note: Sounding,
        expression: NoteExpression,
        value: f64,
        out: &mut Out<'_>,
    ) -> Result<(), EventError> {
        let channel = note.channel;
        let unit = |value: f64| (value.clamp(0.0, 1.0) * 127.0).round() as u8;
        if !self.is_member(channel) {
            if expression == NoteExpression::Pressure {
                return out.push_midi(&[0xa0 | channel, note.key, unit(value)]);
            }
            self.dropped += 1;
            return Ok(());
        }
        let controller = match expression {
            NoteExpression::Tuning => {
                let range = f64::from(self.zones.member_bend_range);
                if range == 0.0 || value.abs() > range {
                    self.dropped += 1;
                    return Ok(());
                }
                let scale = if value < 0.0 { 8192.0 } else { 8191.0 };
                let bend = (8192.0 + value / range * scale).round() as u16;
                return out.push_midi(&[0xe0 | channel, (bend & 127) as u8, (bend >> 7) as u8]);
            }
            NoteExpression::Pressure => return out.push_midi(&[0xd0 | channel, unit(value)]),
            NoteExpression::Brightness => 74,
            NoteExpression::Pan => 10,
            NoteExpression::Expression => 11,
            NoteExpression::Vibrato => 77,
            NoteExpression::Volume => {
                self.dropped += 1;
                return Ok(());
            }
        };
        out.push_midi(&[0xb0 | channel, controller, unit(value)])
    }
    /// MIDI 2.0 to MIDI 1 by the default translation (M2-104-UM 1.1.2, D.2).
    fn translate_ump(&mut self, packet: UmpPacket, out: &mut Out<'_>) -> Result<(), EventError> {
        // SysEx7 packets pass unchanged: the adapter reassembles the message.
        if packet.message_type() == 3 {
            return out.push(EventData::Ump(packet));
        }
        if matches!(packet.message_type(), 1 | 2) {
            return match UmpMidi1::from_packet(packet) {
                Ok(midi) => out.push(EventData::Midi(midi.message())),
                Err(_) => {
                    self.dropped += 1;
                    Ok(())
                }
            };
        }
        let Ok(message) = Midi2Message::from_packet(packet) else {
            self.dropped += 1;
            return Ok(());
        };
        let c = message.channel();
        let seven = |value: u32| (value >> 25) as u8;
        let velocity = |value: u16| ((value >> 9) as u8).max(1);
        match message.kind() {
            Midi2Kind::NoteOn {
                key, velocity: v, ..
            } => out.push_midi(&[0x90 | c, key, velocity(v)]),
            Midi2Kind::NoteOff {
                key, velocity: v, ..
            } => out.push_midi(&[0x80 | c, key, (v >> 9) as u8]),
            Midi2Kind::PolyPressure { key, value } => out.push_midi(&[0xa0 | c, key, seven(value)]),
            Midi2Kind::ControlChange { controller, value } => {
                out.push_midi(&[0xb0 | c, controller, seven(value)])
            }
            Midi2Kind::ChannelPressure { value } => out.push_midi(&[0xd0 | c, seven(value)]),
            Midi2Kind::PitchBend { value } => {
                let bend = value >> 18;
                out.push_midi(&[0xe0 | c, (bend & 127) as u8, (bend >> 7) as u8])
            }
            Midi2Kind::ProgramChange { program, bank } => {
                if let Some((msb, lsb)) = bank {
                    out.push_midi(&[0xb0 | c, 0, msb])?;
                    out.push_midi(&[0xb0 | c, 32, lsb])?;
                }
                out.push_midi(&[0xc0 | c, program])
            }
            Midi2Kind::Controller {
                registered,
                bank,
                index,
                value,
            } => {
                let (high, low) = if registered { (101, 100) } else { (99, 98) };
                out.push_midi(&[0xb0 | c, high, bank])?;
                out.push_midi(&[0xb0 | c, low, index])?;
                out.push_midi(&[0xb0 | c, 6, seven(value)])?;
                out.push_midi(&[0xb0 | c, 38, ((value >> 18) & 127) as u8])
            }
            // No MIDI 1 equivalent (D.2.8).
            _ => {
                self.dropped += 1;
                Ok(())
            }
        }
    }
}

/// Nearest 7-bit velocity; a note-on never becomes 0 (which would end it).
fn velocity7(velocity: f32, on: bool) -> u8 {
    let value = (velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
    if on { value.max(1) } else { value }
}

/// A processor whose input events are converted to its product's
/// [`NoteModel`], and whose generated events are converted for a
/// [`NoteOutput`]; see the [module documentation](self).
pub struct NoteProcessor<P> {
    processor: P,
    converter: NoteConverter,
    output: OutputConverter,
    events: Vec<Event>,
    generated: Vec<Event>,
    converted: Vec<Event>,
}

impl<P> NoteProcessor<P> {
    pub fn new(processor: P, product: &ResolvedProduct<'_>, output: NoteOutput) -> Self {
        let declared = product.product();
        Self::with_converters(
            processor,
            NoteConverter::for_product(product),
            OutputConverter::new(declared.note_model(), declared.mpe(), output),
        )
    }
    pub fn with_converters(
        processor: P,
        converter: NoteConverter,
        output: OutputConverter,
    ) -> Self {
        Self {
            processor,
            converter,
            output,
            events: Vec::new(),
            generated: Vec::new(),
            converted: Vec::new(),
        }
    }
    pub fn processor(&self) -> &P {
        &self.processor
    }
    pub fn processor_mut(&mut self) -> &mut P {
        &mut self.processor
    }
    pub fn converter(&self) -> &NoteConverter {
        &self.converter
    }
    pub fn output_converter(&self) -> &OutputConverter {
        &self.output
    }
    /// Choose where generated events go; takes effect from the next prepare.
    /// Allocates: call on a control thread while the processor is unprepared.
    pub fn set_output(&mut self, target: NoteOutput) {
        self.output.set_target(target);
    }
}

impl<S: Sample, P: Processor<S>> Processor<S> for NoteProcessor<P> {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        if self.converter.model() != NoteModel::Midi1 {
            let empty = Event {
                frame_offset: 0,
                data: EventData::NoteChoke {
                    target: NoteTarget::default(),
                },
            };
            self.events = vec![empty; config.maximum_events()];
            self.generated = vec![empty; config.maximum_output_events()];
            self.converted = vec![empty; config.maximum_output_events()];
            self.output.prepare(config.maximum_output_events());
        }
        self.converter.reset();
        self.output.reset();
        self.processor.prepare(config)
    }
    fn start_audio(&mut self) -> Result<(), ProcessError> {
        self.processor.start_audio()
    }
    fn stop_audio(&mut self) {
        self.processor.stop_audio();
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, S>) -> ProcessStatus {
        if self.converter.model() == NoteModel::Midi1 {
            return self.processor.process(block);
        }
        let count = match self.converter.convert(block.events, &mut self.events) {
            Ok(count) => count,
            Err(_) => {
                block.clear_outputs();
                return ProcessStatus::Fault(ProcessError::Events(EventError::TooMany {
                    count: block.events.len(),
                    maximum: self.events.len(),
                }));
            }
        };
        let frames = block.audio.frames();
        let Ok(empty) = AudioBuffer::separate(&[], &mut [], 0) else {
            block.clear_outputs();
            return ProcessStatus::Fault(ProcessError::LayoutMismatch);
        };
        let audio = std::mem::replace(&mut block.audio, empty);
        let mut inner = ProcessBlock {
            audio,
            auxiliary: block.auxiliary.take(),
            output_events: block
                .output_events
                .is_some()
                .then(|| OutputEvents::new(&mut self.generated, frames)),
            events: &self.events[..count],
            transport: block.transport,
        };
        let status = self.processor.process(&mut inner);
        block.audio = inner.audio;
        block.auxiliary = inner.auxiliary;
        if let (Some(output), Some(generated)) =
            (block.output_events.as_mut(), inner.output_events.as_ref())
        {
            match self
                .output
                .convert(generated.as_slice(), &mut self.converted)
            {
                Ok(count) => {
                    for event in &self.converted[..count] {
                        // Same capacity and frames as the caller's output.
                        let _ = output.push(*event);
                    }
                }
                // More converted events than the output holds: the generated
                // stream is rejected as a whole, as unrepresentable output is.
                Err(_) => {
                    output.clear();
                    self.output.dropped += generated.len() as u64;
                }
            }
        }
        status
    }
    fn reset(&mut self) {
        self.converter.reset();
        self.output.reset();
        self.processor.reset();
    }
    fn try_reset(&mut self) -> Result<(), ProcessError> {
        self.converter.reset();
        self.output.reset();
        self.processor.try_reset()
    }
    fn deactivate(&mut self) {
        self.processor.deactivate();
    }
    fn latency_samples(&self) -> u32 {
        self.processor.latency_samples()
    }
    fn tail(&self) -> Tail {
        self.processor.tail()
    }
}

#[cfg(test)]
mod tests;
