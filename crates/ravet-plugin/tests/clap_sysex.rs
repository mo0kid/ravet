//! SysEx through the CLAP export, hosted in process.
#![cfg(feature = "clap")]
use clack_host::events::{
    event_types::{MidiEvent, MidiSysExEvent},
    io::EventBuffer,
};
use clack_host::prelude::*;
use ravet_foundation::{
    Event, EventData, PrepareError, ProcessBlock, ProcessConfig, ProcessStatus, Processor,
    SysExForm, UmpSysExChunk,
};
use ravet_plugin::{
    __private::clack_plugin::entry::SinglePluginEntry, Category, NotePorts, PluginExport, Product,
    StateFormat, clap::ClapPlugin,
};
use std::sync::Mutex;

static SEEN: Mutex<Vec<Event>> = Mutex::new(Vec::new());
/// The tests share SEEN, so they run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

/// Records its events and echoes MIDI and UMP to its note output.
#[derive(Default)]
struct Echo;
impl Processor<f32> for Echo {
    fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        // Test only: a lock on the audio thread is acceptable here.
        SEEN.lock().unwrap().extend_from_slice(block.events);
        for event in block.events {
            if matches!(event.data, EventData::Midi(_) | EventData::Ump(_))
                && let Some(output) = block.output_events.as_mut()
            {
                let _ = output.push(*event);
            }
        }
        block.audio.clear_outputs();
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {}
}

const PRODUCT: Product<'static> = Product::new(
    "SysEx Test",
    "RAVET",
    "1.0.0",
    "org.ravet.sysex-test",
    Category::Instrument,
    StateFormat {
        tag: *b"RVTSYX01",
        version: 1,
    },
)
.with_notes(NotePorts {
    input: true,
    output: true,
});

struct SysExPlugin;
impl PluginExport for SysExPlugin {
    type Processor = Echo;
    const PRODUCT: Product<'static> = PRODUCT.with_sysex(true);
    fn create() -> Echo {
        Echo
    }
}

struct PlainPlugin;
impl PluginExport for PlainPlugin {
    type Processor = Echo;
    const PRODUCT: Product<'static> = PRODUCT;
    fn create() -> Echo {
        Echo
    }
}

#[allow(unsafe_code)]
fn sysex_event(time: u32, bytes: &'static [u8]) -> MidiSysExEvent {
    // SAFETY: `bytes` is static, so it outlives every use of the event.
    unsafe { MidiSysExEvent::new(time, 0, bytes) }
}

/// The bytes of a generated SysEx event.
#[allow(unsafe_code)]
fn sysex_bytes(event: &MidiSysExEvent) -> Vec<u8> {
    // SAFETY: the plug-in keeps its output bytes until its next process call,
    // and the test reads them before that.
    unsafe { event.data() }.to_vec()
}

static IDENTITY: [u8; 9] = [0xf0, 0x7e, 0x7f, 0x06, 0x01, 0x02, 0x03, 0x04, 0xf7];

macro_rules! hosted {
    ($plugin:ty, $id:literal, $file:literal, |$started:ident| $body:block) => {{
        let entry =
            PluginEntry::load_from_clack::<SinglePluginEntry<ClapPlugin<$plugin>>>($file).unwrap();
        let mut instance = ravet_clap_smoke::instance(&entry, $id).unwrap();
        let stopped = instance
            .activate(
                |_, _| (),
                PluginAudioConfiguration {
                    sample_rate: 48000.0,
                    min_frames_count: 1,
                    max_frames_count: 16,
                },
            )
            .unwrap();
        let mut $started = stopped.start_processing().unwrap();
        $body
        let stopped = $started.stop_processing();
        instance.deactivate(stopped);
    }};
}

fn process<H: HostHandlers>(
    started: &mut StartedPluginAudioProcessor<H>,
    events: &EventBuffer,
    generated: &mut EventBuffer,
) {
    let mut output = [[0.0f32; 16]; 2];
    let mut output_ports = AudioPorts::with_capacity(2, 1);
    let mut outputs = output_ports.with_output_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_output_only(output.iter_mut().map(|c| &mut c[..])),
    }]);
    started
        .process(
            &InputAudioBuffers::empty(),
            &mut outputs,
            &InputEvents::from_buffer(events),
            &mut OutputEvents::from_buffer(generated),
            None,
            None,
        )
        .unwrap();
}

fn chunk(form: SysExForm, payload: &[u8]) -> EventData {
    EventData::Ump(UmpSysExChunk::new(0, None, form, payload).unwrap().packet())
}

#[test]
fn sysex_crosses_the_clap_export_as_whole_messages() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    hosted!(
        SysExPlugin,
        c"org.ravet.sysex-test",
        c"sysex.clap",
        |started| {
            let mut events = EventBuffer::with_capacity(4);
            events.push(&MidiEvent::new(1, 0, [0x90, 60, 100]));
            events.push(&sysex_event(5, &IDENTITY));
            let mut generated = EventBuffer::with_capacity(8);
            SEEN.lock().unwrap().clear();
            process(&mut started, &events, &mut generated);
            // The processor sees seven payload bytes as a Start and an End packet.
            let seen: Vec<_> = SEEN
                .lock()
                .unwrap()
                .iter()
                .map(|e| (e.frame_offset, e.data))
                .collect();
            assert_eq!(seen.len(), 3, "{seen:?}");
            assert_eq!(seen[1], (5, chunk(SysExForm::Start, &IDENTITY[1..7])));
            assert_eq!(seen[2], (5, chunk(SysExForm::End, &IDENTITY[7..8])));
            // The echo comes back as one SysEx event, after the note.
            let output: Vec<_> = generated.iter().collect();
            assert_eq!(output.len(), 2);
            assert!(output[0].as_event::<MidiEvent>().is_some());
            let sysex = output[1]
                .as_event::<MidiSysExEvent>()
                .expect("a SysEx event");
            assert_eq!(output[1].header().time(), 5);
            assert_eq!(sysex_bytes(sysex), IDENTITY);
            // A message with a byte above 127 is not SysEx: dropped.
            static BAD: [u8; 4] = [0xf0, 0x01, 0x80, 0xf7];
            let mut events = EventBuffer::with_capacity(1);
            events.push(&sysex_event(0, &BAD));
            let mut generated = EventBuffer::with_capacity(8);
            SEEN.lock().unwrap().clear();
            process(&mut started, &events, &mut generated);
            assert!(SEEN.lock().unwrap().is_empty() && generated.is_empty());
        }
    );
}

#[test]
fn products_without_sysex_never_see_it() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    hosted!(
        PlainPlugin,
        c"org.ravet.sysex-test",
        c"plain.clap",
        |started| {
            let mut events = EventBuffer::with_capacity(4);
            events.push(&sysex_event(0, &IDENTITY));
            events.push(&MidiEvent::new(1, 0, [0x90, 60, 100]));
            let mut generated = EventBuffer::with_capacity(8);
            SEEN.lock().unwrap().clear();
            process(&mut started, &events, &mut generated);
            let seen = SEEN.lock().unwrap().clone();
            assert_eq!(seen.len(), 1);
            assert!(matches!(seen[0].data, EventData::Midi(_)));
            assert_eq!(generated.len(), 1);
        }
    );
}
