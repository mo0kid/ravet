//! RAVET MPE Synth as a standalone application, through the generic runner.
//!
//! `--check` runs hidden, without devices or saved state, until the page shows
//! the product's controls and the settings popup has received the device list.
//! `--check-audio` also starts and stops the first audio output. `--check-ump`
//! (macOS and Linux) does that with a virtual MIDI source (CoreMIDI, or an
//! ALSA sequencer port) selected as MIDI input and checks that the runner
//! connected it as MIDI 2.0 (UMP) input, as it does for this `Expressive`
//! product. `--check-clock` starts and stops the internal clock (no audio
//! device). `--check-live-midi` (macOS and Linux) connects and disconnects a
//! virtual source while the clock runs. `--internal-clock`
//! runs the application with the internal clock offered in the popup.
use ravet_mpe_synth_plugin::MpeSynthPlugin;
use ravet_plugin::standalone::{RunnerOptions, check_hidden, check_hidden_with, clock, run};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|argument| argument == "--check") {
        check_hidden::<MpeSynthPlugin>(
            &[
                // The editor client received the product's info.
                "window.ravetPlugin && window.ravetPlugin.info && window.ravetPlugin.info.parameters.length === 1",
                // The generated page shows the Level control with its value.
                "document.getElementById('p-level') && document.getElementById('v-level').textContent.startsWith('0.500')",
                // The popup received an io snapshot: its output list has the placeholder.
                "document.getElementById('audio-output').options.length >= 1 && document.getElementById('settings-status').textContent.length > 0",
            ],
            Duration::from_secs(10),
        )?;
        println!(
            "PASS standalone runner: editor info, generated controls and settings popup (hidden)"
        );
        return Ok(());
    }
    if std::env::args().any(|argument| argument == "--check-audio") {
        // Opens the first output for a moment; the synth is silent without notes.
        check_hidden::<MpeSynthPlugin>(
            &[
                "document.getElementById('audio-output').options.length >= 2",
                "(() => { const o = document.getElementById('audio-output'); o.value = o.options[1].value; \
                  o.dispatchEvent(new Event('change')); return true; })()",
                "document.getElementById('output-channels').querySelectorAll('input:checked').length >= 1",
                "(document.getElementById('start').click(), true)",
                "document.getElementById('settings-status').textContent.startsWith('Running')",
                "(document.getElementById('stop').click(), true)",
                "document.getElementById('settings-status').textContent === 'Stopped'",
            ],
            Duration::from_secs(20),
        )?;
        println!("PASS standalone runner: started and stopped the first audio output (hidden)");
        return Ok(());
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if std::env::args().any(|argument| argument == "--check-ump") {
        use ravet_plugin::standalone::midi_device::midir::{self, os::unix::VirtualOutput};
        let name = format!("RAVET MPE Synth check source {}", std::process::id());
        let source = midir::MidiOutput::new(&name)?.create_virtual(&name)?;
        let id = ravet_plugin::standalone::midi_device::input_ports()?
            .into_iter()
            .find(|port| port.name.contains(&name))
            .ok_or("the virtual source is not listed")?
            .id;
        let select = format!(
            "(() => {{ const c = [...document.querySelectorAll('#midi-inputs input')].find(i => i.value === {id:?}); \
              if (!c) return false; c.checked = true; c.dispatchEvent(new Event('change')); return true; }})()"
        );
        check_hidden::<MpeSynthPlugin>(
            &[
                "document.getElementById('audio-output').options.length >= 2",
                "(() => { const o = document.getElementById('audio-output'); o.value = o.options[1].value; \
                  o.dispatchEvent(new Event('change')); return true; })()",
                "document.getElementById('output-channels').querySelectorAll('input:checked').length >= 1",
                &select,
                "(document.getElementById('start').click(), true)",
                "document.getElementById('settings-status').textContent.startsWith('Running') && \
                 document.getElementById('settings-status').textContent.endsWith('MIDI 2.0 input')",
                "(document.getElementById('stop').click(), true)",
                "document.getElementById('settings-status').textContent === 'Stopped'",
            ],
            Duration::from_secs(20),
        )?;
        drop(source);
        println!(
            "PASS standalone runner: virtual MIDI source connected as MIDI 2.0 input (hidden)"
        );
        return Ok(());
    }
    if std::env::args().any(|argument| argument == "--check-clock") {
        // Starts the internal clock (no audio device) and stops it again.
        let options = RunnerOptions {
            internal_clock: true,
            ..RunnerOptions::default()
        };
        check_hidden_with::<MpeSynthPlugin>(
            options,
            &[
                &format!(
                    "Array.from(document.getElementById('audio-output').options).some(o => o.value === '{}')",
                    clock::CLOCK_OUTPUT_ID
                ),
                &format!(
                    "(() => {{ const o = document.getElementById('audio-output'); o.value = '{}'; \
                      o.dispatchEvent(new Event('change')); return true; }})()",
                    clock::CLOCK_OUTPUT_ID
                ),
                "document.getElementById('output-channels').querySelectorAll('input:checked').length >= 1",
                "(document.getElementById('start').click(), true)",
                "document.getElementById('settings-status').textContent.includes('internal clock')",
                "(document.getElementById('stop').click(), true)",
                "document.getElementById('settings-status').textContent === 'Stopped'",
            ],
            Duration::from_secs(20),
        )?;
        println!(
            "PASS standalone runner: started and stopped the internal clock (hidden, no device)"
        );
        return Ok(());
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if std::env::args().any(|argument| argument == "--check-live-midi") {
        // Starts the internal clock without MIDI input, then connects and
        // disconnects a virtual MIDI source while it keeps running.
        use ravet_plugin::standalone::midi_device::midir::{self, os::unix::VirtualOutput};
        let name = format!("RAVET MPE Synth live source {}", std::process::id());
        let source = midir::MidiOutput::new(&name)?.create_virtual(&name)?;
        let id = ravet_plugin::standalone::midi_device::input_ports()?
            .into_iter()
            .find(|port| port.name.contains(&name))
            .ok_or("the virtual source is not listed")?
            .id;
        let toggle = |checked: bool| {
            format!(
                "(() => {{ const c = [...document.querySelectorAll('#midi-inputs input')].find(i => i.value === {id:?}); \
                  if (!c || c.disabled) return false; c.checked = {checked}; \
                  c.dispatchEvent(new Event('change', {{ bubbles: true }})); return true; }})()"
            )
        };
        let (connect, disconnect) = (toggle(true), toggle(false));
        let options = RunnerOptions {
            internal_clock: true,
            ..RunnerOptions::default()
        };
        check_hidden_with::<MpeSynthPlugin>(
            options,
            &[
                &format!(
                    "Array.from(document.getElementById('audio-output').options).some(o => o.value === '{}')",
                    clock::CLOCK_OUTPUT_ID
                ),
                &format!(
                    "(() => {{ const o = document.getElementById('audio-output'); o.value = '{}'; \
                      o.dispatchEvent(new Event('change')); return true; }})()",
                    clock::CLOCK_OUTPUT_ID
                ),
                "document.getElementById('output-channels').querySelectorAll('input:checked').length >= 1",
                "(document.getElementById('start').click(), true)",
                "document.getElementById('settings-status').textContent.includes('internal clock') && \
                 !document.getElementById('settings-status').textContent.includes('MIDI')",
                &connect,
                "document.getElementById('settings-status').textContent.endsWith('MIDI 2.0 input') && \
                 document.getElementById('start').disabled",
                &disconnect,
                "document.getElementById('settings-status').textContent.endsWith('no audio output')",
                "(document.getElementById('stop').click(), true)",
                "document.getElementById('settings-status').textContent === 'Stopped'",
            ],
            Duration::from_secs(20),
        )?;
        drop(source);
        println!(
            "PASS standalone runner: MIDI input connected and disconnected while running (hidden)"
        );
        return Ok(());
    }
    // `--internal-clock` offers processing without an audio device.
    run::<MpeSynthPlugin>(RunnerOptions {
        internal_clock: std::env::args().any(|argument| argument == "--internal-clock"),
        ..RunnerOptions::default()
    })
}
