use ravet_midi_device::{CaptureStatus, PreparedMidiInput, validate_packet};

#[test]
fn rejects_malformed_packets_and_preserves_full_queue_contents() {
    for bytes in [
        &[][..],
        &[0x90, 60],
        &[0x90, 60, 128],
        &[60, 1],
        &[0xf0, 1],
        &[0xf0, 0x90, 0xf7],
        &[0xf0, 1, 0xf7, 0],
        &[0xf9],
    ] {
        assert!(validate_packet(bytes).is_err());
    }
    for capacity in [0, 3, 1025, usize::MAX] {
        assert!(PreparedMidiInput::new(capacity).is_err());
    }
    let (mut input, mut receiver) = PreparedMidiInput::new(2).unwrap();
    assert_eq!(input.capture(7, &[0x90, 60, 1]), CaptureStatus::Accepted);
    assert_eq!(
        input.capture(8, &[0xf0, 0x7d, 1, 0xf7]),
        CaptureStatus::Accepted
    );
    assert_eq!(input.capture(9, &[0x80, 60, 0]), CaptureStatus::Full);
    assert_eq!(
        input.capture(10, &[0xf0, 0x80, 0xf7]),
        CaptureStatus::Invalid
    );
    let first = receiver.pop().unwrap();
    assert_eq!(
        (first.timestamp_microseconds, first.as_bytes()),
        (7, &[0x90, 60, 1][..])
    );
    let second = receiver.pop().unwrap();
    assert_eq!(
        (second.timestamp_microseconds, second.as_bytes()),
        (8, &[0xf0, 0x7d, 1, 0xf7][..])
    );
    assert!(receiver.pop().is_none());
    assert_eq!(receiver.statistics().accepted, 2);
    assert_eq!(receiver.statistics().dropped_full, 1);
    assert_eq!(receiver.statistics().invalid, 1);
}

#[test]
fn maximum_packets_survive_wrap_and_threaded_fifo_handoff() {
    let (mut input, mut receiver) = PreparedMidiInput::new(8).unwrap();
    let producer = std::thread::spawn(move || {
        let mut bytes = [0; 1024];
        bytes[0] = 0xf0;
        bytes[1023] = 0xf7;
        for time in 0..10000 {
            bytes[1..1023].fill((time % 128) as u8);
            while input.capture(time, &bytes) == CaptureStatus::Full {
                std::thread::yield_now();
            }
        }
    });
    for time in 0..10000 {
        let packet = loop {
            if let Some(packet) = receiver.pop() {
                break packet;
            }
            std::thread::yield_now();
        };
        assert_eq!(packet.timestamp_microseconds, time);
        assert_eq!(packet.as_bytes().len(), 1024);
        assert!(
            packet.as_bytes()[1..1023]
                .iter()
                .all(|b| *b == (time % 128) as u8)
        );
    }
    producer.join().unwrap();
    assert_eq!(receiver.statistics().accepted, 10000);
    assert!(receiver.pop().is_none());
    let mut oversized = [0; 1025];
    oversized[0] = 0xf0;
    oversized[1024] = 0xf7;
    assert!(validate_packet(&oversized).is_err());
}

#[test]
fn prepared_callback_and_consumer_do_not_allocate_or_deallocate() {
    let (mut input, mut receiver) = PreparedMidiInput::new(1).unwrap();
    let counts = allocation_counter::measure(|| {
        for time in 0..10000 {
            assert_eq!(input.capture(time, &[0x90, 60, 1]), CaptureStatus::Accepted);
            assert_eq!(input.capture(time, &[0xf8]), CaptureStatus::Full);
            assert_eq!(input.capture(time, &[0x90, 60]), CaptureStatus::Invalid);
            std::hint::black_box(receiver.pop().unwrap());
            assert!(receiver.pop().is_none());
        }
    });
    assert_eq!(counts.count_total, 0);
    assert_eq!(counts.count_current, 0);
    assert_eq!(counts.bytes_current, 0);
}

#[test]
fn arrival_times_map_to_block_offsets_one_block_late() {
    use ravet_midi_device::{MidiBlockClock, PreparedMidiInput};
    use std::time::{Duration, Instant};
    let (mut producer, mut receiver) = PreparedMidiInput::new(8).unwrap();
    let callback = Instant::now() + Duration::from_secs(1);
    // A 480-frame block at 48 kHz covers the 10 ms before its callback.
    let clock = MidiBlockClock::new(callback, 480, 48_000.0);
    for (milliseconds, offset) in [
        (-20i64, 0),
        (-10, 0),
        (-5, 240),
        (-1, 432),
        (0, 479),
        (3, 479),
    ] {
        let received = if milliseconds < 0 {
            callback - Duration::from_millis(milliseconds.unsigned_abs())
        } else {
            callback + Duration::from_millis(milliseconds as u64)
        };
        producer.capture_received(7, &[0x90, 60, 100], received);
        let packet = receiver.pop().unwrap();
        // Stored to the nanosecond, so the round trip is exact enough.
        let error = if packet.received() > received {
            packet.received() - received
        } else {
            received - packet.received()
        };
        assert!(error < Duration::from_micros(1));
        assert_eq!(clock.offset(packet.received()), offset, "{milliseconds} ms");
        assert_eq!(packet.timestamp_microseconds, 7);
    }
    assert_eq!(
        MidiBlockClock::new(callback, 0, 48_000.0).offset(callback),
        0
    );
    assert_eq!(
        MidiBlockClock::new(callback, 64, f64::NAN).offset(callback),
        0
    );
}
