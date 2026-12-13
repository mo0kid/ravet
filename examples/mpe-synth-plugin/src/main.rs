//! RAVET MPE Synth as a standalone application, through the generic runner.
//!
//! `--check` runs hidden, without devices or saved state, until the page shows
//! the product's controls and the settings popup has received the device list,
//! then edits the level before any audio starts and checks the page shows it.
//! `--check-audio` also starts and stops the first audio output, edits while
//! stopped, and changes the output to the internal clock before starting again.
//! `--check-ump` (macOS and Linux) does that with a virtual MIDI source
//! (CoreMIDI, or an ALSA sequencer port) selected as MIDI input and checks that
//! the runner connected it as MIDI 2.0 (UMP) input, as it does for this
//! `Expressive` product. `--check-clock` starts and stops the internal clock
//! (no audio device), editing the level before Start, while running and while
//! stopped. `--check-state` edits while stopped, quits, and checks the saved
//! state file and that a second launch shows the saved value.
//! `--check-live-midi` (macOS and Linux) connects and disconnects a virtual
//! source while the clock runs. `--internal-clock`
//! runs the application with the internal clock offered in the popup.
use ravet_mpe_synth_plugin::MpeSynthPlugin;
use ravet_plugin::standalone::{
    RunnerOptions, RunnerShared, check_hidden, check_hidden_with, clock, run,
};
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
                // Edits before any audio starts: a commit, then a gesture.
                "(window.ravetPlugin.set('level', 0.8), true)",
                "document.getElementById('v-level').textContent.startsWith('0.800') && \
                 Math.abs(window.ravetPlugin.value('level') - 0.8) < 1e-6",
                "(window.ravetPlugin.begin('level'), window.ravetPlugin.update('level', 0.25), \
                  window.ravetPlugin.end('level'), true)",
                "document.getElementById('v-level').textContent.startsWith('0.250') && \
                 !document.getElementById('start').disabled",
            ],
            Duration::from_secs(10),
        )?;
        println!(
            "PASS standalone runner: editor info, generated controls, settings popup and edits before Start (hidden)"
        );
        return Ok(());
    }
    if std::env::args().any(|argument| argument == "--check-audio") {
        // Opens the first output for a moment; the synth is silent without
        // notes. Then Stop, edit, change the output to the internal clock in
        // the popup, and Start again.
        let options = RunnerOptions {
            internal_clock: true,
            ..RunnerOptions::default()
        };
        let clock_output = format!(
            "(() => {{ const o = document.getElementById('audio-output'); o.value = '{}'; \
              o.dispatchEvent(new Event('change')); return true; }})()",
            clock::CLOCK_OUTPUT_ID
        );
        check_hidden_with::<MpeSynthPlugin>(
            options,
            &[
                // The placeholder, a device and the internal clock (listed last).
                "document.getElementById('audio-output').options.length >= 3",
                "(() => { const o = document.getElementById('audio-output'); o.value = o.options[1].value; \
                  o.dispatchEvent(new Event('change')); return true; })()",
                "document.getElementById('output-channels').querySelectorAll('input:checked').length >= 1",
                "(window.ravetPlugin.set('level', 0.7), true)",
                "(document.getElementById('start').click(), true)",
                "document.getElementById('settings-status').textContent.startsWith('Running') && \
                 !document.getElementById('settings-status').textContent.includes('internal clock')",
                "(document.getElementById('stop').click(), true)",
                "document.getElementById('settings-status').textContent === 'Stopped'",
                "(window.ravetPlugin.set('level', 0.4), true)",
                &clock_output,
                "document.getElementById('output-channels').querySelectorAll('input:checked').length >= 1",
                "(document.getElementById('start').click(), true)",
                "document.getElementById('settings-status').textContent.includes('internal clock') && \
                 document.getElementById('v-level').textContent.startsWith('0.400')",
                "(document.getElementById('stop').click(), true)",
                "document.getElementById('settings-status').textContent === 'Stopped'",
            ],
            Duration::from_secs(20),
        )?;
        println!(
            "PASS standalone runner: started and stopped the first audio output, edited while stopped and restarted on the internal clock (hidden)"
        );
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
                // Edit before Start.
                "(window.ravetPlugin.set('level', 0.7), true)",
                "document.getElementById('v-level').textContent.startsWith('0.700')",
                "(document.getElementById('start').click(), true)",
                "document.getElementById('settings-status').textContent.includes('internal clock') && \
                 document.getElementById('v-level').textContent.startsWith('0.700')",
                // Edit while running.
                "(window.ravetPlugin.set('level', 0.6), true)",
                "document.getElementById('v-level').textContent.startsWith('0.600')",
                "(document.getElementById('stop').click(), true)",
                "document.getElementById('settings-status').textContent === 'Stopped'",
                // Edit while stopped, then Start again.
                "(window.ravetPlugin.set('level', 0.3), true)",
                "document.getElementById('v-level').textContent.startsWith('0.300')",
                "(document.getElementById('start').click(), true)",
                "document.getElementById('settings-status').textContent.includes('internal clock') && \
                 document.getElementById('v-level').textContent.startsWith('0.300')",
                "(document.getElementById('stop').click(), true)",
                "document.getElementById('settings-status').textContent === 'Stopped'",
            ],
            Duration::from_secs(20),
        )?;
        println!(
            "PASS standalone runner: internal clock started and stopped twice, edits before Start, while running and while stopped (hidden, no device)"
        );
        return Ok(());
    }
    if std::env::args().any(|argument| argument == "--check-state") {
        // Saved state in a temporary directory, never the user's state file.
        let directory =
            std::env::temp_dir().join(format!("ravet-mpe-synth-state-{}", std::process::id()));
        let path = directory.join("state.ravet");
        let options = RunnerOptions {
            internal_clock: true,
            state_path: Some(path.clone()),
            ..RunnerOptions::default()
        };
        // First launch: run the clock, stop, edit while stopped, quit.
        check_hidden_with::<MpeSynthPlugin>(
            options.clone(),
            &[
                &format!(
                    "(() => {{ const o = document.getElementById('audio-output'); \
                      if (!Array.from(o.options).some(x => x.value === '{0}')) return false; \
                      o.value = '{0}'; o.dispatchEvent(new Event('change')); return true; }})()",
                    clock::CLOCK_OUTPUT_ID
                ),
                "document.getElementById('output-channels').querySelectorAll('input:checked').length >= 1",
                "(document.getElementById('start').click(), true)",
                "document.getElementById('settings-status').textContent.includes('internal clock')",
                "(document.getElementById('stop').click(), true)",
                "document.getElementById('settings-status').textContent === 'Stopped'",
                "(window.ravetPlugin.set('level', 0.3), true)",
                "document.getElementById('v-level').textContent.startsWith('0.300')",
            ],
            Duration::from_secs(20),
        )?;
        let shared = RunnerShared::<MpeSynthPlugin>::new()?;
        let saved = std::fs::read(&path).map(|bytes| shared.load_state(&bytes));
        // Second launch: the page opens with the saved value.
        let reopened = check_hidden_with::<MpeSynthPlugin>(
            options,
            &["document.getElementById('v-level') && \
               document.getElementById('v-level').textContent.startsWith('0.300')"],
            Duration::from_secs(10),
        );
        let _ = std::fs::remove_dir_all(&directory);
        saved??;
        reopened?;
        let level = shared.parameters().get(0);
        if (level - 0.3).abs() > 1e-6 {
            return Err(format!("the saved level is {level}, not 0.3").into());
        }
        println!(
            "PASS standalone runner: an edit made while stopped was saved on quit and restored at the next launch (hidden)"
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
