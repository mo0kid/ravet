//! RAVET MPE Synth as a standalone application, through the generic runner.
//!
//! `--check` runs hidden, without devices or saved state, until the page shows
//! the product's controls and the settings popup has received the device list.
//! `--check-audio` starts and stops the first audio output; `--check-clock`
//! starts and stops the internal clock (no audio device). `--internal-clock`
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
    // `--internal-clock` offers processing without an audio device.
    run::<MpeSynthPlugin>(RunnerOptions {
        internal_clock: std::env::args().any(|argument| argument == "--internal-clock"),
        ..RunnerOptions::default()
    })
}
