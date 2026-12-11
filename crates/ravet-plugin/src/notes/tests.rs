use super::*;
use crate::{Category, NotePorts, Product, ProductError, StateFormat};
use ravet_foundation::{AudioLayout, ParameterId, Transport};

fn midi(bytes: &[u8]) -> EventData {
    EventData::Midi(MidiMessage::from_bytes(bytes).unwrap())
}
fn at(frame_offset: usize, data: EventData) -> Event {
    Event { frame_offset, data }
}
fn ump(channel: u8, kind: Midi2Kind) -> EventData {
    EventData::Ump(Midi2Message::new(0, channel, kind).unwrap().packet())
}
fn convert(converter: &mut NoteConverter, input: &[Event]) -> Vec<Event> {
    let mut output = vec![at(0, midi(&[0xf8])); 64];
    let count = converter.convert(input, &mut output).unwrap();
    output.truncate(count);
    output
}
fn data(events: &[Event]) -> Vec<EventData> {
    events.iter().map(|event| event.data).collect()
}
fn on(id: u32, channel: u8, key: u8, velocity: f32) -> EventData {
    EventData::NoteWithId {
        id: NoteId(id),
        phase: NotePhase::On,
        channel,
        key,
        velocity,
    }
}
fn off(id: u32, channel: u8, key: u8, velocity: f32) -> EventData {
    EventData::NoteWithId {
        id: NoteId(id),
        phase: NotePhase::Off,
        channel,
        key,
        velocity,
    }
}
fn expression(id: u32, channel: u8, key: u8, expression: NoteExpression, value: f64) -> EventData {
    EventData::NoteExpression {
        target: NoteTarget {
            channel: Some(channel),
            key: Some(key),
            id: Some(NoteId(id)),
        },
        expression,
        value,
    }
}
fn decoded(event: &Event) -> Midi2Message {
    match event.data {
        EventData::Ump(packet) => Midi2Message::from_packet(packet).unwrap(),
        other => panic!("expected MIDI 2.0, got {other:?}"),
    }
}

#[test]
fn min_center_max_upscaling_matches_the_specification() {
    // M2-104-UM 1.1.2, D.1.3 and D.3.1 examples.
    for (value, expected) in [
        (0, 0),
        (1, 0x0200),
        (10, 0x1400),
        (64, 0x8000),
        (87, 0xaeba),
        (127, 0xffff),
    ] {
        assert_eq!(scale_up(value, 7, 16), expected, "{value}");
    }
    assert_eq!(scale_up(0x2000, 14, 32), 0x8000_0000);
    assert_eq!(scale_up(0x3fff, 14, 32), u32::MAX);
    assert_eq!(scale_up(127, 7, 32), u32::MAX);
    // Downscaling by shifting returns the original (D.1.2 round trip).
    for value in 0..128u32 {
        assert_eq!(scale_up(value, 7, 32) >> 25, value);
        assert_eq!(scale_up(value, 7, 16) >> 9, value);
    }
    for value in 0..16384u32 {
        assert_eq!(scale_up(value, 14, 32) >> 18, value);
    }
}

#[test]
fn midi1_model_passes_everything_through() {
    let mut converter = NoteConverter::new(NoteModel::Midi1, true, MpeZones::LOWER);
    let input = [
        at(0, midi(&[0x91, 60, 100])),
        at(3, midi(&[0xe1, 0, 0x7f])),
        at(
            5,
            EventData::ParameterValue {
                id: ParameterId(1),
                value: 0.5,
            },
        ),
    ];
    assert_eq!(convert(&mut converter, &input), input);
}

#[test]
fn expressive_assigns_identities_to_midi_notes() {
    let mut converter = NoteConverter::new(NoteModel::Expressive, false, MpeZones::NONE);
    let output = convert(
        &mut converter,
        &[
            at(0, midi(&[0x90, 60, 127])),
            at(1, midi(&[0x90, 64, 64])),
            at(2, midi(&[0x80, 60, 0])),
            at(3, midi(&[0x90, 64, 0])),
            at(4, midi(&[0x80, 67, 10])),
        ],
    );
    assert_eq!(
        output,
        [
            at(0, on(0, 0, 60, 1.0)),
            at(1, on(1, 0, 64, 64.0 / 127.0)),
            at(2, off(0, 0, 60, 0.0)),
            at(3, off(1, 0, 64, 64.0 / 127.0)),
        ]
    );
    // The note-off for a key that is not held is dropped and counted.
    assert_eq!(converter.dropped(), 1);
}

#[test]
fn expressive_keeps_channel_messages_outside_mpe_zones() {
    let mut converter = NoteConverter::new(NoteModel::Expressive, true, MpeZones::NONE);
    let input = [
        at(0, midi(&[0xe0, 0, 0x7f])),
        at(0, midi(&[0xd0, 90])),
        at(0, midi(&[0xb0, 74, 30])),
        at(0, midi(&[0xc0, 5])),
    ];
    // Unconverted messages arrive once, even with raw MIDI requested.
    assert_eq!(convert(&mut converter, &input), input);
}

#[test]
fn expressive_decodes_mpe_member_channels() {
    let mut converter = NoteConverter::new(NoteModel::Expressive, false, MpeZones::LOWER);
    let output = convert(
        &mut converter,
        &[
            // A bend before the note applies to it when it starts.
            at(0, midi(&[0xe1, 0x7f, 0x7f])),
            at(0, midi(&[0x91, 60, 127])),
            at(1, midi(&[0xd1, 127])),
            at(2, midi(&[0xb1, 74, 0])),
            at(3, midi(&[0xe1, 0, 0x40])),
            // The master channel's bend stays a channel message.
            at(4, midi(&[0xe0, 0, 0])),
        ],
    );
    assert_eq!(
        data(&output),
        [
            on(0, 1, 60, 1.0),
            expression(0, 1, 60, NoteExpression::Tuning, 48.0),
            expression(0, 1, 60, NoteExpression::Pressure, 1.0),
            expression(0, 1, 60, NoteExpression::Brightness, 0.0),
            expression(0, 1, 60, NoteExpression::Tuning, 0.0),
            midi(&[0xe0, 0, 0]),
        ]
    );
}

#[test]
fn hosts_configure_mpe_zones_and_bend_ranges() {
    let mut converter = NoteConverter::new(NoteModel::Expressive, false, MpeZones::NONE);
    convert(
        &mut converter,
        &[
            // RPN 6 = 4 on channel 1: a lower zone with four members.
            at(0, midi(&[0xb0, 101, 0])),
            at(0, midi(&[0xb0, 100, 6])),
            at(0, midi(&[0xb0, 6, 4])),
            // RPN 0 = 24 on a member channel sets the member bend range.
            at(0, midi(&[0xb2, 101, 0])),
            at(0, midi(&[0xb2, 100, 0])),
            at(0, midi(&[0xb2, 6, 24])),
        ],
    );
    let zones = converter.zones();
    assert_eq!((zones.lower_members, zones.member_bend_range), (4, 24));
    let output = convert(
        &mut converter,
        &[
            at(0, midi(&[0x94, 60, 127])),
            at(0, midi(&[0xe4, 0, 0])),
            at(0, midi(&[0xe5, 0, 0])),
        ],
    );
    assert_eq!(
        data(&output),
        [
            on(0, 4, 60, 1.0),
            expression(0, 4, 60, NoteExpression::Tuning, -24.0),
            // Channel 6 is outside the four-member zone.
            midi(&[0xe5, 0, 0]),
        ]
    );
    // An upper zone that overlaps shrinks the lower one.
    convert(
        &mut converter,
        &[
            at(0, midi(&[0xbf, 101, 0])),
            at(0, midi(&[0xbf, 100, 6])),
            at(0, midi(&[0xbf, 6, 12])),
        ],
    );
    assert_eq!(
        (
            converter.zones().lower_members,
            converter.zones().upper_members
        ),
        (2, 12)
    );
    converter.reset();
    assert_eq!(converter.zones(), MpeZones::NONE);
}

#[test]
fn raw_midi_precedes_the_converted_events() {
    let mut converter = NoteConverter::new(NoteModel::Expressive, true, MpeZones::NONE);
    let output = convert(&mut converter, &[at(7, midi(&[0x90, 60, 127]))]);
    assert_eq!(
        output,
        [at(7, midi(&[0x90, 60, 127])), at(7, on(0, 0, 60, 1.0))]
    );
}

#[test]
fn expressive_reads_midi2_at_full_resolution() {
    let mut converter = NoteConverter::new(NoteModel::Expressive, false, MpeZones::NONE);
    let output = convert(
        &mut converter,
        &[
            at(
                0,
                ump(
                    3,
                    Midi2Kind::NoteOn {
                        key: 60,
                        velocity: 0x8000,
                        attribute_type: 0,
                        attribute: 0,
                    },
                ),
            ),
            // Per-note pitch bend sensitivity (RPN 00/07) of 12 semitones.
            at(
                1,
                ump(
                    3,
                    Midi2Kind::Controller {
                        registered: true,
                        bank: 0,
                        index: 7,
                        value: 12 << 25,
                    },
                ),
            ),
            at(
                2,
                ump(
                    3,
                    Midi2Kind::PerNotePitchBend {
                        key: 60,
                        value: u32::MAX,
                    },
                ),
            ),
            at(2, ump(3, Midi2Kind::PerNotePitchBend { key: 60, value: 0 })),
            at(
                3,
                ump(
                    3,
                    Midi2Kind::PerNoteController {
                        registered: true,
                        key: 60,
                        index: 74,
                        value: u32::MAX,
                    },
                ),
            ),
            at(3, ump(3, Midi2Kind::PolyPressure { key: 60, value: 0 })),
            // An assignable per-note controller has no expression: delivered as is.
            at(
                4,
                ump(
                    3,
                    Midi2Kind::PerNoteController {
                        registered: false,
                        key: 60,
                        index: 5,
                        value: 9,
                    },
                ),
            ),
            at(
                5,
                ump(
                    3,
                    Midi2Kind::NoteOff {
                        key: 60,
                        velocity: 0xffff,
                        attribute_type: 0,
                        attribute: 0,
                    },
                ),
            ),
        ],
    );
    assert_eq!(
        data(&output),
        [
            on(0, 3, 60, 0x8000 as f32 / 65535.0),
            ump(
                3,
                Midi2Kind::Controller {
                    registered: true,
                    bank: 0,
                    index: 7,
                    value: 12 << 25
                }
            ),
            expression(0, 3, 60, NoteExpression::Tuning, 12.0),
            expression(0, 3, 60, NoteExpression::Tuning, -12.0),
            expression(0, 3, 60, NoteExpression::Brightness, 1.0),
            expression(0, 3, 60, NoteExpression::Pressure, 0.0),
            ump(
                3,
                Midi2Kind::PerNoteController {
                    registered: false,
                    key: 60,
                    index: 5,
                    value: 9
                }
            ),
            off(0, 3, 60, 1.0),
        ]
    );
}

#[test]
fn host_note_identities_are_kept() {
    let mut converter = NoteConverter::new(NoteModel::Expressive, false, MpeZones::NONE);
    let input = [
        at(0, on(900, 0, 60, 0.5)),
        at(1, expression(900, 0, 60, NoteExpression::Volume, 2.0)),
        at(2, off(900, 0, 60, 0.5)),
    ];
    assert_eq!(convert(&mut converter, &input), input);
    let output = convert(
        &mut converter,
        &[at(
            0,
            EventData::NoteOn {
                channel: 2,
                key: 61,
                velocity: 0.25,
            },
        )],
    );
    assert_eq!(data(&output), [on(0, 2, 61, 0.25)]);
}

#[test]
fn midi2_model_translates_midi1_by_the_default_translation() {
    let mut converter = NoteConverter::new(NoteModel::Midi2, false, MpeZones::NONE);
    let output = convert(
        &mut converter,
        &[
            at(0, midi(&[0x92, 60, 64])),
            at(1, midi(&[0x92, 60, 0])),
            at(2, midi(&[0xe2, 0, 0x40])),
            at(2, midi(&[0xe2, 0x7f, 0x7f])),
            at(3, midi(&[0xd2, 127])),
            at(3, midi(&[0xb2, 7, 64])),
            at(4, midi(&[0xf8])),
        ],
    );
    let kinds: Vec<_> = output[..6]
        .iter()
        .map(|event| decoded(event).kind())
        .collect();
    assert_eq!(
        kinds,
        [
            Midi2Kind::NoteOn {
                key: 60,
                velocity: 0x8000,
                attribute_type: 0,
                attribute: 0
            },
            Midi2Kind::NoteOff {
                key: 60,
                velocity: 0x8000,
                attribute_type: 0,
                attribute: 0
            },
            Midi2Kind::PitchBend { value: 0x8000_0000 },
            Midi2Kind::PitchBend { value: u32::MAX },
            Midi2Kind::ChannelPressure { value: u32::MAX },
            Midi2Kind::ControlChange {
                controller: 7,
                value: 0x8000_0000
            },
        ]
    );
    assert!(
        output[..6]
            .iter()
            .all(|event| decoded(event).channel() == 2)
    );
    // System messages keep their MIDI 1 form (message type 1).
    let EventData::Ump(clock) = output[6].data else {
        panic!()
    };
    assert_eq!(clock.as_words(), [0x10f8_0000]);
    assert_eq!(output.len(), 7);
}

#[test]
fn midi2_model_combines_rpn_and_bank_sequences() {
    let mut converter = NoteConverter::new(NoteModel::Midi2, false, MpeZones::NONE);
    let output = convert(
        &mut converter,
        &[
            at(0, midi(&[0xb0, 101, 0])),
            at(0, midi(&[0xb0, 100, 0])),
            at(0, midi(&[0xb0, 6, 12])),
            at(0, midi(&[0xb0, 38, 0])),
            at(1, midi(&[0xb0, 0, 1])),
            at(1, midi(&[0xb0, 32, 2])),
            at(2, midi(&[0xc0, 3])),
            // A data entry without its LSB is sent at the end of the block.
            at(5, midi(&[0xb1, 99, 1])),
            at(5, midi(&[0xb1, 98, 2])),
            at(6, midi(&[0xb1, 6, 64])),
        ],
    );
    assert_eq!(output.len(), 3);
    assert_eq!(
        decoded(&output[0]).kind(),
        Midi2Kind::Controller {
            registered: true,
            bank: 0,
            index: 0,
            value: scale_up(12 << 7, 14, 32)
        }
    );
    assert_eq!(
        decoded(&output[1]).kind(),
        Midi2Kind::ProgramChange {
            program: 3,
            bank: Some((1, 2))
        }
    );
    assert_eq!(output[2].frame_offset, 6);
    assert_eq!(decoded(&output[2]).channel(), 1);
    assert_eq!(
        decoded(&output[2]).kind(),
        Midi2Kind::Controller {
            registered: false,
            bank: 1,
            index: 2,
            value: 0x8000_0000
        }
    );
}

#[test]
fn midi2_model_turns_note_expressions_into_per_note_messages() {
    let mut converter = NoteConverter::new(NoteModel::Midi2, false, MpeZones::NONE);
    let output = convert(
        &mut converter,
        &[
            at(0, on(5, 1, 62, 1.0)),
            at(1, expression(5, 1, 62, NoteExpression::Tuning, 48.0)),
            at(1, expression(5, 1, 62, NoteExpression::Tuning, -24.0)),
            at(2, expression(5, 1, 62, NoteExpression::Brightness, 1.0)),
            at(2, expression(5, 1, 62, NoteExpression::Pressure, 0.0)),
            // Beyond the 48-semitone per-note range, and volume: dropped.
            at(3, expression(5, 1, 62, NoteExpression::Tuning, 60.0)),
            at(3, expression(5, 1, 62, NoteExpression::Volume, 1.0)),
            // An identity alone is resolved from the held note.
            at(
                4,
                EventData::NoteOffScoped {
                    target: NoteTarget {
                        id: Some(NoteId(5)),
                        ..NoteTarget::default()
                    },
                    velocity: 1.0,
                },
            ),
        ],
    );
    let kinds: Vec<_> = output.iter().map(|event| decoded(event).kind()).collect();
    assert_eq!(
        kinds,
        [
            Midi2Kind::NoteOn {
                key: 62,
                velocity: 0xffff,
                attribute_type: 0,
                attribute: 0
            },
            Midi2Kind::PerNotePitchBend {
                key: 62,
                value: u32::MAX
            },
            Midi2Kind::PerNotePitchBend {
                key: 62,
                value: 0x4000_0000
            },
            Midi2Kind::PerNoteController {
                registered: true,
                key: 62,
                index: 74,
                value: u32::MAX
            },
            Midi2Kind::PolyPressure { key: 62, value: 0 },
            Midi2Kind::NoteOff {
                key: 62,
                velocity: 0xffff,
                attribute_type: 0,
                attribute: 0
            },
        ]
    );
    assert_eq!(converter.dropped(), 2);
}

#[test]
fn conversion_reports_an_overfull_block() {
    let mut converter = NoteConverter::new(NoteModel::Expressive, true, MpeZones::NONE);
    let mut output = [at(0, midi(&[0xf8])); 1];
    assert!(
        converter
            .convert(&[at(0, midi(&[0x90, 60, 1]))], &mut output)
            .is_err()
    );
}

#[test]
fn held_notes_are_bounded() {
    let mut converter = NoteConverter::new(NoteModel::Expressive, false, MpeZones::NONE);
    let mut output = [at(0, midi(&[0xf8])); 1];
    for index in 0..MAXIMUM_HELD_NOTES + 1 {
        let note = midi(&[0x90 | (index / 128) as u8, (index % 128) as u8, 1]);
        converter.convert(&[at(0, note)], &mut output).unwrap();
    }
    // The oldest note was forgotten to make room.
    assert_eq!(converter.dropped(), 1);
    assert_eq!(
        converter
            .convert(&[at(0, midi(&[0x80, 0, 0]))], &mut output)
            .unwrap(),
        0
    );
}

#[test]
fn note_models_need_note_ports_and_valid_zones() {
    const STATE: StateFormat = StateFormat {
        tag: *b"NOTETEST",
        version: 1,
    };
    let product = Product::new(
        "Notes",
        "RAVET",
        "1.0.0",
        "org.ravet.notes",
        Category::Effect,
        STATE,
    );
    assert_eq!(
        product
            .with_note_model(NoteModel::Expressive)
            .resolve()
            .unwrap_err(),
        ProductError::InvalidNoteModel
    );
    assert_eq!(
        product.with_sysex(true).resolve().unwrap_err(),
        ProductError::SysExWithoutNotes
    );
    let product = product.with_notes(NotePorts {
        input: true,
        output: false,
    });
    assert!(product.with_note_model(NoteModel::Midi2).resolve().is_ok());
    assert!(
        product
            .with_sysex(true)
            .resolve()
            .unwrap()
            .product()
            .sysex()
    );
    for zones in [
        MpeZones {
            lower_members: 7,
            upper_members: 8,
            ..MpeZones::NONE
        },
        MpeZones {
            lower_members: 16,
            ..MpeZones::NONE
        },
        MpeZones {
            member_bend_range: 97,
            ..MpeZones::LOWER
        },
    ] {
        assert_eq!(
            product.with_mpe(zones).resolve().unwrap_err(),
            ProductError::InvalidMpeZones
        );
    }
    assert!(
        MpeZones {
            lower_members: 7,
            upper_members: 7,
            ..MpeZones::NONE
        }
        .is_valid()
    );
}

/// Records the events it receives.
struct Recorder {
    seen: Vec<Event>,
}
impl Processor<f32> for Recorder {
    fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        for event in block.events {
            if self.seen.len() < self.seen.capacity() {
                self.seen.push(*event);
            }
        }
        block.audio.clear_outputs();
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {}
}

#[test]
fn the_processor_receives_converted_events_without_allocating() {
    let converter = NoteConverter::new(NoteModel::Expressive, false, MpeZones::LOWER);
    let mut processor = NoteProcessor::with_converters(
        Recorder {
            seen: Vec::with_capacity(4096),
        },
        converter,
        OutputConverter::new(NoteModel::Expressive, MpeZones::NONE, NoteOutput::Native),
    );
    processor
        .prepare(ProcessConfig::new(48000.0, 64, 64, AudioLayout::STEREO_INSTRUMENT).unwrap())
        .unwrap();
    let mut output = [[0.0f32; 64]; 2];
    let measured = allocation_counter::measure(|| {
        for _ in 0..100 {
            let events = [
                at(0, midi(&[0x91, 60, 100])),
                at(10, midi(&[0xe1, 0, 0x60])),
                at(20, midi(&[0x81, 60, 0])),
            ];
            let mut outputs = output.each_mut().map(|channel| &mut channel[..]);
            let audio = AudioBuffer::separate(&[], &mut outputs, 64).unwrap();
            let status =
                processor.process(&mut ProcessBlock::new(audio, &events, Transport::default()));
            assert_eq!(status, ProcessStatus::Continue);
        }
    });
    assert_eq!(measured.count_total, 0);
    let seen = &processor.processor().seen;
    // From the second block on, the note also starts with the channel's last bend.
    assert_eq!(seen.len(), 3 + 99 * 4);
    assert_eq!(seen[0], at(0, on(0, 1, 60, 100.0 / 127.0)));
    assert!(matches!(
        seen[1].data,
        EventData::NoteExpression {
            expression: NoteExpression::Tuning,
            ..
        }
    ));
    assert_eq!(seen[1].frame_offset, 10);
    assert_eq!(seen[2], at(20, off(0, 1, 60, 0.0)));
}

#[test]
fn an_overfull_converted_block_is_rejected_and_silenced() {
    let converter = NoteConverter::new(NoteModel::Expressive, true, MpeZones::NONE);
    let mut processor = NoteProcessor::with_converters(
        Recorder {
            seen: Vec::with_capacity(8),
        },
        converter,
        OutputConverter::new(NoteModel::Expressive, MpeZones::NONE, NoteOutput::Native),
    );
    processor
        .prepare(ProcessConfig::new(48000.0, 64, 1, AudioLayout::STEREO_INSTRUMENT).unwrap())
        .unwrap();
    let mut output = [[1.0f32; 8]; 2];
    let mut outputs = output.each_mut().map(|channel| &mut channel[..]);
    let audio = AudioBuffer::separate(&[], &mut outputs, 8).unwrap();
    let events = [at(0, midi(&[0x90, 60, 100]))];
    let status = processor.process(&mut ProcessBlock::new(audio, &events, Transport::default()));
    assert!(matches!(
        status,
        ProcessStatus::Fault(ProcessError::Events(_))
    ));
    assert!(processor.processor().seen.is_empty());
    assert!(output.iter().flatten().all(|sample| *sample == 0.0));
}

fn convert_out(converter: &mut OutputConverter, input: &[Event]) -> Vec<EventData> {
    let mut output = vec![at(0, midi(&[0xf8])); 64];
    let count = converter.convert(input, &mut output).unwrap();
    output[..count].iter().map(|event| event.data).collect()
}

#[test]
fn expressive_output_becomes_mpe_with_allocated_member_channels() {
    let mut converter =
        OutputConverter::new(NoteModel::Expressive, MpeZones::LOWER, NoteOutput::Midi1);
    let output = convert_out(
        &mut converter,
        &[
            at(0, on(10, 0, 60, 1.0)),
            at(0, on(11, 0, 64, 0.001)),
            at(1, expression(11, 0, 64, NoteExpression::Tuning, 48.0)),
            at(1, expression(11, 0, 64, NoteExpression::Tuning, -12.0)),
            at(2, expression(10, 0, 60, NoteExpression::Pressure, 1.0)),
            at(2, expression(10, 0, 60, NoteExpression::Brightness, 0.5)),
            at(3, off(10, 0, 60, 0.5)),
            // Channel 1 is free again, but channels 3 to 15 have never been
            // used, so the next note takes channel 3.
            at(4, on(12, 0, 67, 1.0)),
        ],
    );
    assert_eq!(
        output,
        [
            // The MPE configuration message for a 15-member lower zone.
            midi(&[0xb0, 101, 0]),
            midi(&[0xb0, 100, 6]),
            midi(&[0xb0, 6, 15]),
            midi(&[0x91, 60, 127]),
            // A velocity that rounds to 0 is sent as 1.
            midi(&[0x92, 64, 1]),
            midi(&[0xe2, 0x7f, 0x7f]),
            midi(&[0xe2, 0x00, 0x30]),
            midi(&[0xd1, 127]),
            midi(&[0xb1, 74, 64]),
            midi(&[0x81, 60, 64]),
            midi(&[0x93, 67, 127]),
        ]
    );
    // The configuration is sent once until a reset.
    assert_eq!(
        convert_out(&mut converter, &[at(0, off(12, 0, 67, 0.0))]),
        [midi(&[0x83, 67, 0])]
    );
    converter.reset();
    assert_eq!(
        convert_out(&mut converter, &[at(0, midi(&[0xf8]))]).len(),
        4
    );
}

#[test]
fn expressive_output_without_zones_keeps_channels() {
    let mut converter =
        OutputConverter::new(NoteModel::Expressive, MpeZones::NONE, NoteOutput::Midi1);
    let output = convert_out(
        &mut converter,
        &[
            at(0, on(1, 5, 60, 1.0)),
            at(1, expression(1, 5, 60, NoteExpression::Pressure, 0.5)),
            at(1, expression(1, 5, 60, NoteExpression::Tuning, 1.0)),
            at(1, expression(9, 5, 61, NoteExpression::Pressure, 0.5)),
            at(
                2,
                EventData::NoteChoke {
                    target: NoteTarget {
                        channel: Some(5),
                        ..NoteTarget::default()
                    },
                },
            ),
            at(
                3,
                EventData::NoteEnd {
                    target: NoteTarget::default(),
                },
            ),
            at(
                3,
                EventData::ParameterValue {
                    id: ParameterId(1),
                    value: 0.5,
                },
            ),
        ],
    );
    assert_eq!(
        output,
        [
            midi(&[0x95, 60, 127]),
            midi(&[0xa5, 60, 64]),
            midi(&[0x85, 60, 0]),
            EventData::ParameterValue {
                id: ParameterId(1),
                value: 0.5
            },
        ]
    );
    // Tuning outside MPE, and pressure for a note that is not sounding.
    assert_eq!(converter.dropped(), 2);
}

#[test]
fn midi2_output_follows_the_default_translation_to_midi1() {
    let mut converter = OutputConverter::new(NoteModel::Midi2, MpeZones::NONE, NoteOutput::Midi1);
    let output = convert_out(
        &mut converter,
        &[
            at(
                0,
                ump(
                    4,
                    Midi2Kind::NoteOn {
                        key: 60,
                        velocity: 0x0100,
                        attribute_type: 0,
                        attribute: 0,
                    },
                ),
            ),
            at(0, ump(4, Midi2Kind::PitchBend { value: 0x8000_0000 })),
            at(
                1,
                ump(
                    4,
                    Midi2Kind::Controller {
                        registered: true,
                        bank: 0,
                        index: 0,
                        value: scale_up(12 << 7 | 50, 14, 32),
                    },
                ),
            ),
            at(
                2,
                ump(
                    4,
                    Midi2Kind::ProgramChange {
                        program: 9,
                        bank: Some((1, 2)),
                    },
                ),
            ),
            at(3, ump(4, Midi2Kind::PerNotePitchBend { key: 60, value: 0 })),
            at(
                4,
                ump(
                    4,
                    Midi2Kind::NoteOff {
                        key: 60,
                        velocity: 0xffff,
                        attribute_type: 0,
                        attribute: 0,
                    },
                ),
            ),
        ],
    );
    assert_eq!(
        output,
        [
            midi(&[0x94, 60, 1]),
            midi(&[0xe4, 0, 0x40]),
            midi(&[0xb4, 101, 0]),
            midi(&[0xb4, 100, 0]),
            midi(&[0xb4, 6, 12]),
            midi(&[0xb4, 38, 50]),
            midi(&[0xb4, 0, 1]),
            midi(&[0xb4, 32, 2]),
            midi(&[0xc4, 9]),
            midi(&[0x84, 60, 127]),
        ]
    );
    assert_eq!(converter.dropped(), 1);
}

#[test]
fn native_output_and_midi1_products_pass_through() {
    let input = [
        at(0, on(1, 0, 60, 1.0)),
        at(1, ump(0, Midi2Kind::PitchBend { value: 0 })),
    ];
    for mut converter in [
        OutputConverter::new(NoteModel::Expressive, MpeZones::LOWER, NoteOutput::Native),
        OutputConverter::new(NoteModel::Midi1, MpeZones::LOWER, NoteOutput::Midi1),
    ] {
        assert_eq!(convert_out(&mut converter, &input), data(&input));
    }
}

#[test]
fn note_event_output_scopes_expressions_for_vst3() {
    let mut converter = OutputConverter::new(
        NoteModel::Expressive,
        MpeZones::LOWER,
        NoteOutput::NoteEvents,
    );
    converter.prepare(64);
    let output = convert_out(
        &mut converter,
        &[
            at(0, on(4, 1, 60, 1.0)),
            // A MIDI note from the product gets an identity too.
            at(0, midi(&[0x92, 62, 127])),
            at(1, expression(4, 1, 60, NoteExpression::Tuning, 2.0)),
            at(1, expression(4, 1, 60, NoteExpression::Pressure, 0.5)),
            // An MPE member bend becomes a tuning expression for channel 2's note.
            at(2, midi(&[0xe2, 0x7f, 0x7f])),
            at(
                3,
                EventData::NoteChoke {
                    target: NoteTarget {
                        channel: Some(1),
                        ..NoteTarget::default()
                    },
                },
            ),
            at(3, midi(&[0xb0, 7, 100])),
        ],
    );
    let id = |id| NoteTarget {
        id: Some(NoteId(id)),
        ..NoteTarget::default()
    };
    assert_eq!(
        output,
        [
            on(4, 1, 60, 1.0),
            on(0, 2, 62, 1.0),
            EventData::NoteExpression {
                target: id(4),
                expression: NoteExpression::Tuning,
                value: 2.0
            },
            expression(4, 1, 60, NoteExpression::Pressure, 0.5),
            EventData::NoteExpression {
                target: id(0),
                expression: NoteExpression::Tuning,
                value: 48.0
            },
            off(4, 1, 60, 0.0),
            midi(&[0xb0, 7, 100]),
        ]
    );
}

#[test]
fn ump_output_carries_midi2_for_event_lists() {
    let mut converter = OutputConverter::new(NoteModel::Midi2, MpeZones::NONE, NoteOutput::Ump);
    converter.prepare(64);
    let note = ump(
        0,
        Midi2Kind::NoteOn {
            key: 60,
            velocity: 0x1234,
            attribute_type: 0,
            attribute: 0,
        },
    );
    let output = convert_out(
        &mut converter,
        &[
            at(0, note),
            at(1, midi(&[0x91, 61, 64])),
            at(2, midi(&[0xf8])),
        ],
    );
    assert_eq!(output[0], note);
    assert_eq!(
        decoded(&at(0, output[1])).kind(),
        Midi2Kind::NoteOn {
            key: 61,
            velocity: 0x8000,
            attribute_type: 0,
            attribute: 0
        }
    );
    let EventData::Ump(clock) = output[2] else {
        panic!()
    };
    assert_eq!(clock.as_words(), [0x10f8_0000]);
    // Back to MIDI 1 after a target change.
    converter.set_target(NoteOutput::Midi1);
    assert_eq!(
        convert_out(&mut converter, &[at(0, note)]),
        [midi(&[0x90, 60, 9])]
    );
}

#[test]
fn sysex_packets_pass_every_conversion_unchanged() {
    use ravet_foundation::{SysExForm, UmpSysExChunk};
    let sysex = |form, payload: &[u8]| {
        EventData::Ump(UmpSysExChunk::new(0, None, form, payload).unwrap().packet())
    };
    let input = [
        at(2, sysex(SysExForm::Start, &[0x7e, 0x7f, 6, 1, 0, 1])),
        at(2, sysex(SysExForm::End, &[2])),
    ];
    for model in [NoteModel::Midi1, NoteModel::Expressive, NoteModel::Midi2] {
        // Input: every model delivers the packets as they came.
        let mut converter = NoteConverter::new(model, false, MpeZones::LOWER);
        assert_eq!(
            data(&convert(&mut converter, &input)),
            data(&input),
            "{model:?}"
        );
        // Output: every target keeps them for the adapter to reassemble.
        for target in [
            NoteOutput::Native,
            NoteOutput::Midi1,
            NoteOutput::NoteEvents,
            NoteOutput::Ump,
        ] {
            let mut converter = OutputConverter::new(model, MpeZones::LOWER, target);
            converter.prepare(64);
            let output = convert_out(&mut converter, &input);
            // Expressive MIDI 1 output announces its zones first.
            let output: Vec<_> = output
                .into_iter()
                .filter(|data| !matches!(data, EventData::Midi(_)))
                .collect();
            assert_eq!(output, data(&input), "{model:?} {target:?}");
            assert_eq!(converter.dropped(), 0);
        }
    }
}
