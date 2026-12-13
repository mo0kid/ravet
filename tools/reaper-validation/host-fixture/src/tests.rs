use super::*;
use ravet_foundation::{AudioBuffer, Event, Transport};

fn sysex(payload: &[u8], form: SysExForm) -> Event {
    Event {
        frame_offset: 0,
        data: EventData::Ump(UmpSysExChunk::new(0, None, form, payload).unwrap().packet()),
    }
}

fn config() -> ProcessConfig {
    ProcessConfig::new(48_000.0, 4, 8, AudioLayout::STEREO)
        .unwrap()
        .with_auxiliary_buses(&[
            AudioLayout::new(2, 0).unwrap(),
            AudioLayout::new(0, 2).unwrap(),
        ])
        .unwrap()
}

/// Runs one 4-frame block; returns main 1, main 2, stem 1 and stem 2.
fn render<S: Precise + Copy>(fixture: &mut Fixture, events: &[Event]) -> [[S; 4]; 4]
where
    Fixture: Processor<S>,
{
    let one = S::from_f64(0.5);
    let side = S::from_f64(0.75);
    let main_in = [[one; 4], [one; 4]];
    let side_in = [[side; 4], [S::default(); 4]];
    let (mut main_out, mut stem_out) = ([[S::default(); 4]; 2], [[S::default(); 4]; 2]);
    {
        let inputs: [&[S]; 2] = [&main_in[0], &main_in[1]];
        let [main_l, main_r] = &mut main_out;
        let mut outputs: [&mut [S]; 2] = [main_l, main_r];
        let side_inputs: [&[S]; 2] = [&side_in[0], &side_in[1]];
        let mut no_outputs: [&mut [S]; 0] = [];
        let [stem_l, stem_r] = &mut stem_out;
        let mut stem_outputs: [&mut [S]; 2] = [stem_l, stem_r];
        let mut auxiliary = [
            AudioBuffer::separate(&side_inputs, &mut no_outputs, 4).unwrap(),
            AudioBuffer::separate(&[], &mut stem_outputs, 4).unwrap(),
        ];
        let mut block = ProcessBlock::new(
            AudioBuffer::separate(&inputs, &mut outputs, 4).unwrap(),
            events,
            Transport::default(),
        );
        block.auxiliary = Some(&mut auxiliary);
        assert_eq!(fixture.process(&mut block), ProcessStatus::Continue);
    }
    [main_out[0], main_out[1], stem_out[0], stem_out[1]]
}

#[test]
fn latch_message_is_recognised_exactly() {
    assert_eq!(
        latch_value(&sysex(&[0x7d, 0x52, 0x56, 127], SysExForm::Complete).data),
        Some(1.0)
    );
    assert_eq!(
        latch_value(&sysex(&[0x7d, 0x52, 0x56, 0], SysExForm::Complete).data),
        Some(0.0)
    );
    // Wrong prefix, wrong length, or only part of a longer message.
    assert_eq!(
        latch_value(&sysex(&[0x7d, 0x52, 0x57, 64], SysExForm::Complete).data),
        None
    );
    assert_eq!(
        latch_value(&sysex(&[0x7d, 0x52, 0x56], SysExForm::Complete).data),
        None
    );
    assert_eq!(
        latch_value(&sysex(&[0x7d, 0x52, 0x56, 64], SysExForm::Start).data),
        None
    );
}

#[test]
fn extra_state_round_trips_and_rejects_bad_data() {
    let latch = Latch::default();
    latch.set(64.0 / 127.0);
    let saved = latch.save_extra().unwrap();
    let restored = Latch::default();
    restored.load_extra(&saved).unwrap();
    assert_eq!(restored.get(), 64.0 / 127.0);
    assert!(restored.load_extra(&[1, 2, 3]).is_err());
    assert!(restored.load_extra(&2.0f64.to_le_bytes()).is_err());
    assert_eq!(restored.get(), 64.0 / 127.0);
    // State saved without extra data returns to the default.
    restored.load_extra(&[]).unwrap();
    assert_eq!(restored.get(), 0.0);
}

#[test]
fn each_channel_reports_its_fact_in_both_precisions() {
    let instance = FixtureInstance(Arc::default());
    let mut fixture = instance.processor();
    Processor::<f64>::prepare(&mut fixture, config()).unwrap();
    let gain = Event {
        frame_offset: 0,
        data: EventData::ParameterValue {
            id: GAIN,
            value: 0.5,
        },
    };
    let out: [[f64; 4]; 4] = render(
        &mut fixture,
        &[gain, sysex(&[0x7d, 0x52, 0x56, 64], SysExForm::Complete)],
    );
    assert_eq!(out[0], [0.25; 4]);
    assert_eq!(out[1], [F64_MARKER; 4]);
    assert_eq!(out[2], [0.75; 4]);
    assert_eq!(out[3], [64.0 / 127.0; 4]);
    // The latch belongs to the instance: a new processor reports it too.
    let mut second = instance.processor();
    Processor::<f32>::prepare(&mut second, config()).unwrap();
    let out: [[f32; 4]; 4] = render(&mut second, &[]);
    assert_eq!(out[0], [0.5; 4]);
    assert_eq!(out[1], [F32_MARKER; 4]);
    assert_eq!(out[2], [0.75; 4]);
    assert_eq!(out[3], [(64.0f64 / 127.0) as f32; 4]);
    assert_eq!(
        instance.save_extra().unwrap(),
        (64.0f64 / 127.0).to_le_bytes()
    );
}

#[test]
fn product_validates() {
    let product = HostFixturePlugin::PRODUCT;
    assert_eq!(product.auxiliary_buses().len(), 2);
    assert!(product.sysex());
    assert_eq!(
        product.precision(),
        if F64_ONLY {
            Precision::F64
        } else {
            Precision::Both
        }
    );
    assert!(product.resolve().is_ok());
}
