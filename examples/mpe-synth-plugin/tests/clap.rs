//! The MPE synth through its CLAP export, hosted in process: MPE over MIDI 1
//! and CLAP note expressions both bend and shape its voices.
use clack_extensions::note_ports::{NoteDialect, NotePortInfoBuffer, PluginNotePorts};
use clack_host::events::{
    Pckn,
    event_types::{MidiEvent, NoteExpressionEvent, NoteExpressionType, NoteOnEvent},
    io::EventBuffer,
};
use clack_host::prelude::*;
use ravet_mpe_synth_plugin::MpeSynthPlugin;
use ravet_plugin::{__private::clack_plugin::entry::SinglePluginEntry, clap::ClapPlugin};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 4800;

/// Upward zero crossings of the left channel: about the frequency / 10 for a
/// 0.1 s block.
fn crossings(samples: &[f32]) -> usize {
    samples
        .windows(2)
        .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
        .count()
}

struct Session {
    instance: PluginInstance<ravet_clap_smoke::SmokeHost>,
    started: Option<StartedPluginAudioProcessor<ravet_clap_smoke::SmokeHost>>,
}
impl Session {
    fn new(entry: &PluginEntry) -> Self {
        let mut instance = ravet_clap_smoke::instance(entry, c"org.ravet.mpe-synth").unwrap();
        let stopped = instance
            .activate(
                |_, _| (),
                PluginAudioConfiguration {
                    sample_rate: RATE,
                    min_frames_count: 1,
                    max_frames_count: BLOCK as u32,
                },
            )
            .unwrap();
        let started = Some(stopped.start_processing().unwrap());
        Self { instance, started }
    }
    fn render(&mut self, events: &EventBuffer) -> Vec<f32> {
        let mut output = [vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]];
        let mut ports = AudioPorts::with_capacity(2, 1);
        let mut outputs = ports.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only(output.iter_mut().map(|c| &mut c[..])),
        }]);
        self.started
            .as_mut()
            .unwrap()
            .process(
                &InputAudioBuffers::empty(),
                &mut outputs,
                &InputEvents::from_buffer(events),
                &mut OutputEvents::void(),
                None,
                None,
            )
            .unwrap();
        let [left, _] = output;
        left
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let stopped = self.started.take().unwrap().stop_processing();
        self.instance.deactivate(stopped);
    }
}

fn entry() -> PluginEntry {
    PluginEntry::load_from_clack::<SinglePluginEntry<ClapPlugin<MpeSynthPlugin>>>(c"mpe.clap")
        .unwrap()
}

#[test]
fn the_note_port_prefers_clap_notes_and_accepts_mpe() {
    let entry = entry();
    let mut instance = ravet_clap_smoke::instance(&entry, c"org.ravet.mpe-synth").unwrap();
    let handle = instance.plugin_handle();
    let ports = handle.get_extension::<PluginNotePorts>().unwrap();
    let mut buffer = NotePortInfoBuffer::new();
    let port = ports.get(&handle, 0, true, &mut buffer).unwrap();
    assert_eq!(port.preferred_dialect, Some(NoteDialect::Clap));
    assert!(
        port.supported_dialects
            .contains(clack_extensions::note_ports::NoteDialects::MIDI_MPE)
    );
    assert_eq!(ports.count(&handle, false), 0);
}

#[test]
fn mpe_member_bend_and_pressure_reach_the_voice() {
    let entry = entry();
    let mut session = Session::new(&entry);
    let mut events = EventBuffer::with_capacity(2);
    // A4 on member channel 2.
    events.push(&MidiEvent::new(0, 0, [0x91, 69, 100]));
    let plain = session.render(&events);
    assert!(
        (43..=45).contains(&crossings(&plain)),
        "{}",
        crossings(&plain)
    );
    // A member-channel bend of about +12 semitones (range 48): 880 Hz.
    events.clear();
    events.push(&MidiEvent::new(0, 0, [0xe1, 0x00, 0x50]));
    let bent = session.render(&events);
    assert!(
        (87..=89).contains(&crossings(&bent)),
        "{}",
        crossings(&bent)
    );
    // Pressure 0 on the member channel silences the voice (after the ramp).
    events.clear();
    events.push(&MidiEvent::new(0, 0, [0xd1, 0, 0]));
    let pressed = session.render(&events);
    assert!(pressed[100..].iter().all(|sample| *sample == 0.0));
}

#[test]
fn clap_note_expressions_bend_the_voice() {
    let entry = entry();
    let mut session = Session::new(&entry);
    let mut events = EventBuffer::with_capacity(2);
    let note = Pckn::new(0u16, 0u16, 57u16, 9u32);
    events.push(&NoteOnEvent::new(0, note, 1.0));
    events.push(&NoteExpressionEvent::new(
        0,
        note,
        NoteExpressionType::Tuning,
        12.0,
    ));
    // A3 (220 Hz) up an octave.
    let output = session.render(&events);
    assert!(
        (43..=45).contains(&crossings(&output)),
        "{}",
        crossings(&output)
    );
}
