//! The MPE synth's voices, driven directly with expressive events.
use ravet_foundation::{
    AudioBuffer, AudioLayout, Event, EventData, NoteExpression, NoteId, NotePhase, NoteTarget,
    ProcessBlock, ProcessConfig, ProcessStatus, Processor, Transport,
};
use ravet_mpe_synth_plugin::dsp::{MpeSynth, VOICES};

fn run(synth: &mut MpeSynth, events: &[Event]) -> ProcessStatus {
    let mut output = [[0.0f32; 64]; 2];
    let mut outputs = output.each_mut().map(|channel| &mut channel[..]);
    let audio = AudioBuffer::separate(&[], &mut outputs, 64).unwrap();
    synth.process(&mut ProcessBlock::new(audio, events, Transport::default()))
}
fn note(id: u32, key: u8, phase: NotePhase) -> Event {
    Event {
        frame_offset: 0,
        data: EventData::NoteWithId {
            id: NoteId(id),
            phase,
            channel: 1,
            key,
            velocity: 0.5,
        },
    }
}

#[test]
fn expressions_follow_identities_and_voices_are_bounded() {
    let mut synth = MpeSynth::default();
    synth
        .prepare(ProcessConfig::new(48_000.0, 64, 64, AudioLayout::STEREO_INSTRUMENT).unwrap())
        .unwrap();
    assert_eq!(run(&mut synth, &[]), ProcessStatus::Silence);
    let tune = Event {
        frame_offset: 1,
        data: EventData::NoteExpression {
            target: NoteTarget {
                id: Some(NoteId(7)),
                ..NoteTarget::default()
            },
            expression: NoteExpression::Tuning,
            value: 12.0,
        },
    };
    assert_eq!(
        run(&mut synth, &[note(7, 57, NotePhase::On), tune]),
        ProcessStatus::Continue
    );
    let voice = synth.voices().iter().find(|voice| voice.id == 7).unwrap();
    assert!((voice.frequency() - 440.0).abs() < 1e-9);
    assert_eq!(voice.level(), 0.5);
    // Seventeen notes: the oldest voice is taken.
    for id in 100..100 + VOICES as u32 {
        run(&mut synth, &[note(id, 60, NotePhase::On)]);
    }
    assert!(synth.voices().iter().all(|voice| voice.id != 7));
    let allocated = allocation_counter::measure(|| {
        for id in 100..100 + VOICES as u32 {
            run(&mut synth, &[note(id, 60, NotePhase::Off)]);
        }
        for _ in 0..200 {
            run(&mut synth, &[]);
        }
    });
    assert_eq!(allocated.count_total, 0);
    // Released voices end after the release ramp.
    assert_eq!(run(&mut synth, &[]), ProcessStatus::Silence);
}
