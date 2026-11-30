//! Optional driver smoke test. Only connects to the private virtual source created here;
//! never opens an audio device, reads app settings or subscribes to a user's controller.
#![cfg(target_os = "linux")]

use std::{
    thread,
    time::{Duration, Instant},
};

use guitar_core::{
    backend::midi::MidiInputManager,
    shared::midi::{
        MidiAction, MidiProfile, MidiTrigger, ProgramAddress, SwitchMode,
        router::{Command, MidiRouter},
        wire::MidiEvent,
    },
};
use midir::{MidiOutput, MidiOutputConnection, os::unix::VirtualOutput};

fn source(name: &str) -> MidiOutputConnection {
    MidiOutput::new(name)
        .expect("ALSA sequencer")
        .create_virtual("scripted footboard")
        .expect("private source")
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "timed out waiting for the ALSA sequencer"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires /dev/snd/seq (no controller or audio hardware needed)"]
fn midi_alsa_virtual_footboard_survives_unplug_and_reconnect() {
    let name = format!("gva-test-footboard-{}", std::process::id());
    let mut board = source(&name);
    let mut midi = MidiInputManager::new();
    wait_until(|| {
        midi.refresh(None, true);
        midi.ports().iter().any(|n| n.starts_with(&name))
    });
    let wanted = midi.ports().iter().find(|n| n.starts_with(&name)).unwrap().clone();
    midi.connect(&wanted).unwrap();
    wait_until(|| {
        midi.refresh(Some(&wanted), false);
        midi.port() == Some(&wanted)
    });
    let connected = midi.generation();

    let mut profile = MidiProfile {
        follow_clock: true,
        ..Default::default()
    };
    let latch = MidiAction::TogglePedal(0);
    profile.bind(
        MidiTrigger::ControlChange {
            channel: 1,
            controller: 80,
        },
        latch,
    );
    profile.bindings[0].mode = SwitchMode::AnyValue;
    profile.bind(MidiTrigger::Note { channel: 1, note: 60 }, MidiAction::ToggleMute);
    profile.bindings[1].mode = SwitchMode::Momentary;
    profile.map_program(
        ProgramAddress {
            channel: 1,
            msb: 2,
            lsb: 5,
            program: 7,
        },
        9,
    );
    let mut router = MidiRouter::default();
    let messages: &[&[u8]] = &[
        &[0xfa],
        &[0xb1, 0, 2],
        &[0xb1, 32, 5],
        &[0xc1, 7],
        &[0xf8],
        &[0xb1, 80, 127],
        &[0xb1, 80, 0],
        &[0xb1, 80, 127],
        &[0xb1, 80, 0],
        &[0x91, 60, 12],
        &[0xfc],
    ];
    for bytes in messages {
        board.send(bytes).unwrap();
    }
    let mut events = Vec::new();
    wait_until(|| {
        events.extend(midi.poll());
        events.len() >= messages.len()
    });
    assert_eq!(midi.generation(), connected);
    assert_eq!(events.len(), messages.len());
    assert!(
        events.windows(2).all(|w| w[0].0 <= w[1].0),
        "capture timestamps should be monotonic"
    );
    let actions: Vec<_> = events
        .into_iter()
        .flat_map(|(us, event)| router.route(&profile, us, event, None))
        .collect();
    assert_eq!(
        actions,
        [
            Command::Transport(true),
            Command::LoadSlot(9),
            Command::Fire(latch),
            Command::Fire(latch),
            Command::Fire(latch),
            Command::Fire(latch),
            Command::Gate(MidiAction::ToggleMute, true),
            Command::Transport(false)
        ]
    );

    // No note-off is sent. A port loss must release the hold and discard its bank.
    drop(board);
    wait_until(|| {
        midi.refresh(Some(&wanted), true);
        midi.port().is_none()
    });
    assert_ne!(midi.generation(), connected);
    assert_eq!(router.reset(), [Command::Gate(MidiAction::ToggleMute, false)]);
    let disconnected = midi.generation();
    let mut board = source(&name);
    wait_until(|| {
        midi.refresh(Some(&wanted), true);
        midi.port() == Some(&wanted)
    });
    assert_ne!(midi.generation(), disconnected);
    board.send(&[0xc1, 1]).unwrap();
    let mut actions = Vec::new();
    wait_until(|| {
        for (us, event) in midi.poll() {
            actions.extend(router.route(&profile, us, event, None));
        }
        !actions.is_empty()
    });
    assert_eq!(actions, [Command::LoadSlot(1)]);
    assert_eq!(
        router.monitor.last,
        Some(MidiEvent::Input(MidiTrigger::ProgramChange { channel: 1 }, 1))
    );
    eprintln!(
        "ALSA virtual board: {} scripted messages received in order, four latching presses, unplug release, reconnect PC with bank zero",
        messages.len()
    );

    // Leave the ALSA endpoint open: this models a powered USB interface whose DIN cable
    // (not the USB connection) is removed. No disconnect scan or hardware is required.
    let g = midi.generation();
    board.send(&[0xfe]).unwrap();
    board.send(&[0xfa]).unwrap();
    board.send(&[0x91, 60, 1]).unwrap();
    let mut started = Vec::new();
    wait_until(|| {
        for (us, e) in midi.poll() {
            started.extend(router.route(&profile, us, e, None));
        }
        started.len() >= 2
    });
    assert_eq!(
        started,
        [Command::Transport(true), Command::Gate(MidiAction::ToggleMute, true)]
    );
    let silent = Instant::now();
    wait_until(|| {
        midi.poll();
        midi.active_sense_lost()
    });
    assert_ne!(midi.generation(), g);
    assert_eq!(midi.port(), Some(wanted.as_str()), "USB endpoint is still connected");
    assert_eq!(
        router.reset(),
        [Command::Gate(MidiAction::ToggleMute, false), Command::Transport(false)]
    );
    eprintln!(
        "ALSA: heartbeat loss detected {:.1} ms after consuming the last control; port stayed open",
        silent.elapsed().as_secs_f64() * 1000.0
    );
    board.send(&[0xc1, 3]).unwrap();
    let mut resumed = Vec::new();
    wait_until(|| {
        for (us, e) in midi.poll() {
            resumed.extend(router.route(&profile, us, e, None));
        }
        !resumed.is_empty()
    });
    assert_eq!(resumed, [Command::LoadSlot(3)]);
    assert!(!midi.active_sense_lost());
}
