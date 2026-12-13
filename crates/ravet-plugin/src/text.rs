//! Parameter value text shared by every export format.
//!
//! CLAP and the native table (VST3, AUv2, AAX, LV2) format and parse values
//! with these functions, so hosts show the same text everywhere.
use crate::product::{Parameter, ParameterRole};
use ravet_foundation::ParameterScale;
use std::fmt::{self, Write};

/// Whether a parameter is an on/off switch: the bypass parameter, or a stepped
/// parameter with exactly the values 0 and 1, no unit, no value names and no
/// display range.
fn is_switch(parameter: &Parameter<'_>) -> bool {
    let range = parameter.range();
    parameter.role() == ParameterRole::Bypass
        || (range.intervals() == Some(1)
            && range.minimum() == 0.0
            && range.maximum() == 1.0
            && parameter.unit().is_empty()
            && parameter.value_names().is_empty()
            && parameter.display_range().is_none())
}

/// The name of a canonical value of a parameter with value names.
fn value_name<'a>(parameter: &Parameter<'a>, value: f32) -> Option<&'a str> {
    let index = (value - parameter.range().minimum()).round();
    parameter
        .value_names()
        .get(usize::try_from(index as i64).ok()?)
        .copied()
}

/// Map a plain value onto the display range, or back with `inverse`.
fn display(parameter: &Parameter<'_>, value: f64, inverse: bool) -> f64 {
    let range = parameter.range();
    let Some((low, high)) = parameter.display_range() else {
        return value;
    };
    let (plain, shown) = (
        (f64::from(range.minimum()), f64::from(range.maximum())),
        (f64::from(low), f64::from(high)),
    );
    let (from, to) = if inverse {
        (shown, plain)
    } else {
        (plain, shown)
    };
    to.0 + (value - from.0) / (from.1 - from.0) * (to.1 - to.0)
}

/// Write a physical value as text: clamped and snapped first, then the value's
/// name for parameters with [value names](Parameter::with_value_names), and
/// `On`/`Off` for switches (the bypass parameter and unitless 0/1 toggles).
/// Otherwise a number, on the [display range](Parameter::with_display_range)
/// when there is one: whole for integral stepped values and logarithmic
/// values of 1,000 or more, one decimal (dropped when it is zero) from 100, and
/// two decimals below 100, so a value that is not whole never reads as one.
/// The unit follows after a space when the parameter has one. Nonfinite
/// values fail.
pub fn write_value(parameter: &Parameter<'_>, value: f64, output: &mut impl Write) -> fmt::Result {
    let range = parameter.range();
    let value = range.canonicalize(value as f32).ok_or(fmt::Error)?;
    if !parameter.value_names().is_empty() {
        return output.write_str(value_name(parameter, value).ok_or(fmt::Error)?);
    }
    if is_switch(parameter) {
        return output.write_str(if value >= 0.5 { "On" } else { "Off" });
    }
    let shown = display(parameter, f64::from(value), false);
    // A displayed value is rounded to f32 precision, so 0.7 on 0..10 reads 7.
    let shown = if parameter.display_range().is_some() {
        f64::from(shown as f32)
    } else {
        shown
    };
    let decimals = match (range.intervals(), range.scale()) {
        (Some(_), _) if shown.fract() == 0.0 => 0,
        (_, ParameterScale::Logarithmic) if shown.abs() >= 1000.0 => 0,
        _ if shown.abs() >= 100.0 => 1,
        _ => 2,
    };
    let mut number = format!("{shown:.decimals$}");
    if decimals == 1 && number.ends_with(".0") {
        number.truncate(number.len() - 2);
    }
    output.write_str(&number)?;
    if !parameter.unit().is_empty() {
        write!(output, " {}", parameter.unit())?;
    }
    Ok(())
}

/// [`write_value`] into a new string.
pub fn format_value(parameter: &Parameter<'_>, value: f64) -> Option<String> {
    let mut text = String::new();
    write_value(parameter, value, &mut text).ok()?;
    Some(text)
}

/// Parse text written by [`write_value`] or typed by a user: a value name
/// (ignoring case and surrounding space) for parameters with value names;
/// `On`/`Off` for switches; otherwise a number with an optional unit suffix,
/// on the display range when there is one. Parameters with value names also
/// accept their plain number. The result is clamped and snapped to the
/// parameter's range.
pub fn parse_value(parameter: &Parameter<'_>, text: &str) -> Option<f32> {
    let text = text.trim();
    let range = parameter.range();
    let names = parameter.value_names();
    if let Some(index) = names.iter().position(|name| *name == text).or_else(|| {
        let lower = text.to_lowercase();
        names.iter().position(|name| name.to_lowercase() == lower)
    }) {
        return range.canonicalize(range.minimum() + index as f32);
    }
    let number = text.strip_suffix(parameter.unit()).unwrap_or(text).trim();
    let value = match (is_switch(parameter), number) {
        (true, "On" | "on") => 1.0,
        (true, "Off" | "off") => 0.0,
        _ => {
            let shown = number
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())?;
            display(parameter, shown, true) as f32
        }
    };
    range.canonicalize(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trips() {
        let gain = Parameter::linear("gain", "Gain", -60.0, 12.0, 0.0).with_unit("dB");
        assert_eq!(format_value(&gain, -6.5).unwrap(), "-6.50 dB");
        assert_eq!(format_value(&gain, 99.0).unwrap(), "12.00 dB");
        assert_eq!(parse_value(&gain, " -6.50 dB "), Some(-6.5));
        assert_eq!(parse_value(&gain, "-100"), Some(-60.0));
        assert_eq!(parse_value(&gain, "loud"), None);
        assert!(format_value(&gain, f64::NAN).is_none());

        let tone = Parameter::logarithmic("tone", "Tone", 20.0, 20_000.0, 1000.0).with_unit("Hz");
        assert_eq!(format_value(&tone, 1234.4).unwrap(), "1234 Hz");
        assert_eq!(format_value(&tone, 100.3125).unwrap(), "100.3 Hz");
        assert_eq!(format_value(&tone, 820.0).unwrap(), "820 Hz");
        let mix = Parameter::linear("mix", "Mix", 0.0, 100.0, 50.0).with_unit("%");
        assert_eq!(format_value(&mix, 100.0).unwrap(), "100 %");
        assert_eq!(format_value(&mix, 45.0).unwrap(), "45.00 %");
        assert_eq!(format_value(&tone, 55.123).unwrap(), "55.12 Hz");

        let steps = Parameter::stepped("division", "Division", 0.0, 9.0, 9, 3.0);
        assert_eq!(format_value(&steps, 3.4).unwrap(), "3");
        assert_eq!(parse_value(&steps, "3.6"), Some(4.0));

        let bypass = Parameter::bypass("bypass", "Bypass");
        assert_eq!(format_value(&bypass, 1.0).unwrap(), "On");
        assert_eq!(format_value(&bypass, 0.0).unwrap(), "Off");
        assert_eq!(parse_value(&bypass, "on"), Some(1.0));
        assert_eq!(parse_value(&bypass, "Off"), Some(0.0));

        let toggle = Parameter::toggle("sync", "Sync", true);
        assert_eq!(format_value(&toggle, 1.0).unwrap(), "On");
        assert_eq!(format_value(&toggle, 0.0).unwrap(), "Off");
        assert_eq!(parse_value(&toggle, "off"), Some(0.0));
        assert_eq!(parse_value(&toggle, "1"), Some(1.0));
        // A two-value stepped parameter with a unit stays numeric.
        let pair = Parameter::stepped("octave", "Octave", 0.0, 1.0, 1, 0.0).with_unit("oct");
        assert_eq!(format_value(&pair, 1.0).unwrap(), "1 oct");
    }

    #[test]
    fn value_names_show_and_parse() {
        let waveform =
            Parameter::toggle("waveform", "Waveform", false).with_value_names(&["Saw", "Square"]);
        assert_eq!(format_value(&waveform, 0.0).unwrap(), "Saw");
        assert_eq!(format_value(&waveform, 1.0).unwrap(), "Square");
        assert_eq!(format_value(&waveform, 0.7).unwrap(), "Square");
        assert_eq!(parse_value(&waveform, " square "), Some(1.0));
        assert_eq!(parse_value(&waveform, "Saw"), Some(0.0));
        assert_eq!(parse_value(&waveform, "On"), None);
        assert_eq!(parse_value(&waveform, "1"), Some(1.0));

        let sync = Parameter::stepped("sync", "Sync", 0.0, 2.0, 2, 0.0)
            .with_unit("mode")
            .with_value_names(&["Internal", "Host", "MIDI clock"]);
        let texts: Vec<_> = (0..3)
            .map(|v| format_value(&sync, f64::from(v)).unwrap())
            .collect();
        assert_eq!(texts, ["Internal", "Host", "MIDI clock"]);
        assert_eq!(parse_value(&sync, "midi CLOCK"), Some(2.0));
        assert_eq!(parse_value(&sync, "Clock"), None);

        // Names index from the minimum.
        let octave = Parameter::stepped("octave", "Octave", -1.0, 1.0, 2, 0.0)
            .with_value_names(&["Down", "Centre", "Up"]);
        assert_eq!(format_value(&octave, -1.0).unwrap(), "Down");
        assert_eq!(format_value(&octave, 1.0).unwrap(), "Up");
        assert_eq!(parse_value(&octave, "up"), Some(1.0));
        assert_eq!(parse_value(&octave, "-1"), Some(-1.0));
    }

    #[test]
    fn display_range_shows_and_parses() {
        let drive =
            Parameter::linear("drive", "Drive", 0.0, 1.0, 0.5).with_display_range(0.0, 10.0);
        assert_eq!(format_value(&drive, 0.5).unwrap(), "5.00");
        assert_eq!(format_value(&drive, 0.7).unwrap(), "7.00");
        assert_eq!(format_value(&drive, 1.0).unwrap(), "10.00");
        assert_eq!(format_value(&drive, 0.0).unwrap(), "0.00");
        assert_eq!(parse_value(&drive, "7"), Some(0.7));
        assert_eq!(parse_value(&drive, "10"), Some(1.0));
        assert_eq!(parse_value(&drive, "25"), Some(1.0));
        assert_eq!(parse_value(&drive, "nan"), None);
        // Round trips over the range.
        for step in 0..=100 {
            let value = step as f32 / 100.0;
            let text = format_value(&drive, f64::from(value)).unwrap();
            let back = parse_value(&drive, &text).unwrap();
            assert!((back - value).abs() < 1e-6, "{text}");
        }

        // A stepped 0/1 switch with a display range is numeric.
        let toggle = Parameter::toggle("t", "T", false).with_display_range(0.0, 10.0);
        assert_eq!(format_value(&toggle, 1.0).unwrap(), "10");
        assert_eq!(parse_value(&toggle, "10"), Some(1.0));

        // Reversed and offset, with a unit.
        let pan = Parameter::linear("pan", "Pan", 0.0, 1.0, 0.5)
            .with_display_range(100.0, -100.0)
            .with_unit("%");
        assert_eq!(format_value(&pan, 0.0).unwrap(), "100 %");
        assert_eq!(format_value(&pan, 0.5).unwrap(), "0.00 %");
        assert_eq!(format_value(&pan, 0.75).unwrap(), "-50.00 %");
        assert_eq!(parse_value(&pan, "-50 %"), Some(0.75));
    }
}
