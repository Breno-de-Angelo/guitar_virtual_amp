use super::*;
use crate::shared::tab::import::{load_score_bytes, pre_rse_score};
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::path::PathBuf;

const DEMO: &str = include_str!("../../../../tests/fixtures/rse_opening.gpif");

fn zip_score(xml: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        "Content/score.gpif",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(xml.as_bytes()).unwrap();
    zip.start_file(
        "Content/Assets/demo.mp3",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"synthetic asset bytes").unwrap();
    zip.finish().unwrap().into_inner()
}

#[test]
fn rse_gp8_score_keeps_sound_notes_and_backing_on_their_tracks() {
    let score = load_score_bytes(&zip_score(DEMO), Some("gp5")).unwrap();
    assert_eq!(score.initial_tempo, 96.0);
    assert_eq!(
        score.backing_audio.as_deref(),
        Some(b"synthetic asset bytes".as_slice())
    );
    assert_eq!(score.sync_points[0].audio_secs, 0.1);
    let t = &score.tracks[0];
    assert_eq!(t.tuning, [64, 59, 55, 50, 45, 40]);
    assert_eq!(
        t.bars[0].voices[0]
            .iter()
            .map(|b| b.notes[0].fret)
            .collect::<Vec<_>>(),
        [0, 3, 5, 7]
    );
    assert_eq!(t.program, 29);
    assert!(
        crate::shared::tab::tone::guess_tone(t).is_none(),
        "active file rig wins over GM"
    );
    let tone = t.file_tone.as_ref().unwrap();
    assert_eq!(tone.sound, "Stage amp");
    assert_eq!(tone.slots.len(), 5);
    assert_eq!(tone.slots[3].name, "X99_CustomEcho");
    assert!(tone.slots[3].pedal.is_none());
    let chain = tone.chain().unwrap();
    assert_eq!(
        chain
            .iter()
            .map(|p| (p.description.name(), p.enabled))
            .collect::<Vec<_>>(),
        [
            ("Distortion", false),
            ("Amp", true),
            ("Low Pass", true),
            ("Delay", true)
        ]
    );
    assert!(matches!(
        chain[1].description,
        PedalDescription::Amp(AmpParams {
            voicing: AmpVoicing::Lead,
            ..
        })
    ));
    assert_eq!(score.tracks[1].program, 27);
    assert_eq!(
        crate::shared::tab::tone::guess_tone(&score.tracks[1])
            .unwrap()
            .factory_preset,
        "Pop Clean"
    );
    assert!(
        score.tracks[1]
            .file_tone
            .as_ref()
            .unwrap()
            .chain()
            .is_none()
    );
}

#[test]
fn rse_gp6_compressed_and_plain_keep_only_the_opening_rail() {
    let xml = r#"<GPIF><Score/><MasterTrack/><Tracks><Track id="0"><Name>Bass</Name>
        <GeneralMidi><Program>33</Program></GeneralMidi><RSE><EffectChains>
        <EffectChain><Rail name="FirstRail"><Effect id="A10_StackClassic"/><Effect id="E31_EqBEq"><ByPass/></Effect></Rail></EffectChain>
        <EffectChain><Rail><Effect id="E03_OverdriveScreamer"/></Rail></EffectChain></EffectChains></RSE></Track></Tracks>
        <MasterBars/><Bars/><Voices/><Beats/><Notes/><Rhythms/></GPIF>"#;
    let bcfs = guitarpro::io::gpx::pack_bcfs("score.gpif", xml.as_bytes());
    let bcfz = guitarpro::io::gpx::compress_bcfz(&bcfs);
    for data in [bcfs, bcfz] {
        let score = load_score_bytes(&data, None).unwrap();
        let t = &score.tracks[0];
        assert_eq!(t.program, 33);
        let chain = t.file_tone.as_ref().unwrap().chain().unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].description.name(), "Amp");
        assert_eq!(chain[1].description.name(), "EQ");
        assert!(!chain[1].enabled);
    }
}

#[test]
fn rse_bypassed_board_is_bit_identical_to_dry_until_its_footswitch_is_on() {
    use crate::backend::pedals::pedal::PedalChain;
    let xml = DEMO.replace("<Effect id=\"Fender Twin\"><Bypass/></Effect>",
        "<Effect id='Mesa'><Bypass/><Parameters>0.7 0.5 0.5 0.5</Parameters></Effect><Effect id='E30_EqGEq'><Bypass/></Effect>");
    let score = load_score_bytes(&zip_score(&xml), None).unwrap();
    let track = &score.tracks[1];
    let tone = track.file_tone.as_ref().unwrap();
    assert!(tone.chain().is_none());
    assert_eq!(
        crate::shared::tab::tone::guess_tone(track)
            .unwrap()
            .factory_preset,
        "Pop Clean"
    );
    let mut pedals = tone.bypassed_chain().unwrap();
    assert_eq!(
        pedals
            .iter()
            .map(|p| (p.description.name(), p.enabled))
            .collect::<Vec<_>>(),
        [("Amp", false), ("EQ", false)]
    );
    // Every possible i16 input, including both rails, across uneven callback blocks.
    let input: Vec<i16> = (i16::MIN..=i16::MAX).collect();
    let render = |pedals| {
        let mut chain = PedalChain::from_description(pedals);
        let mut out = input.clone();
        for block in out.chunks_mut(127) {
            chain.process_block(block);
        }
        out.iter().zip(&input).filter(|(a, b)| a != b).count()
    };
    let dry = render(pedals.clone());
    pedals[0].enabled = true;
    let on = render(pedals);
    eprintln!(
        "RSE changed samples out of {}: bypassed={dry}, amp enabled={on}",
        input.len()
    );
    assert_eq!(dry, 0);
    assert!(on > 60_000);
    assert!(
        score.tracks[0]
            .file_tone
            .as_ref()
            .unwrap()
            .bypassed_chain()
            .is_none()
    );
}

#[test]
fn rse_maps_common_models_and_clamps_knobs_without_shifting_them() {
    let knobs = Knobs::parse("1.5 NaN -3 broken");
    let amp_of = |id| match map_gear(id, &knobs).unwrap() {
        PedalDescription::Amp(a) => a,
        _ => panic!("not an amp"),
    };
    let twin = amp_of("Fender Twin Reverb");
    assert_eq!(twin.voicing, AmpVoicing::Clean);
    assert_eq!(
        (twin.gain, twin.bass, twin.mid, twin.treble),
        (1.75, 0.0, -8.0, 0.0)
    );
    assert_eq!(amp_of("Marshall JCM-800").voicing, AmpVoicing::Crunch);
    assert_eq!(
        amp_of("Mesa/Boogie Dual Rectifier").voicing,
        AmpVoicing::Lead
    );
    let pedals = [
        ("tube screamer", "Distortion"),
        ("E15_ChorusEnsemble", "Chorus"),
        ("M11_DelayTapeDelay", "Delay"),
        ("E25_ReverbSpring", "Reverb"),
        ("Cabinet 2x12", "Low Pass"),
    ];
    for (id, name) in pedals {
        assert_eq!(map_gear(id, &knobs).unwrap().name(), name);
    }
    for id in [
        "Not a Marshall JCM-800",
        "somewhere/evil.wav",
        "Future Cabinet",
        "Unknown",
    ] {
        assert!(map_gear(id, &knobs).is_none());
    }
    let PedalDescription::Delay(d) = map_gear("Delay", &Knobs::parse("inf 2 -1")).unwrap() else {
        unreachable!()
    };
    assert!((d.delay_ms - 333.6).abs() < 0.001);
    assert_eq!((d.feedback, d.mix), (0.85, 0.0));
}

#[test]
fn rse_studio_processors_compress_peaks_and_leave_a_room_tail() {
    use crate::backend::pedals::pedal::PedalChain;
    let rig = |slots: &str| {
        let xml = format!(
            "<GPIF><Tracks><Track><Sounds><Sound><RSE><EffectChain>{slots}</EffectChain></RSE></Sound></Sounds></Track></Tracks></GPIF>"
        );
        track_sounds(&xml, 1)
            .pop()
            .unwrap()
            .tone
            .unwrap()
            .chain()
            .unwrap()
    };
    let dynamics =
        "<Effect id='M07_DynamicClassicDynamic'><Parameters>0.25 0.5 0.5</Parameters></Effect>";
    let room = "<Effect id='M04_StudioReverbRoomAmbience'><Parameters>1 0.25 0.4 0.3 0</Parameters></Effect>";
    let both = rig(&format!("{dynamics}{room}"));
    assert_eq!(
        both.iter()
            .map(|p| p.description.name())
            .collect::<Vec<_>>(),
        ["Compressor", "Reverb"]
    );
    // Same inputs as the missing-slot (pass-through) baseline. Measure the
    // settled loud/quiet levels separately so makeup isn't mistaken for compression.
    let steady = |level: i16| {
        let mut block = vec![level; 12_000];
        PedalChain::from_description(rig(dynamics)).process_block(&mut block);
        *block.last().unwrap()
    };
    let quiet = steady(2_000);
    let loud = steady(24_000);
    let mut impulse = vec![0; 24_000];
    impulse[0] = 16_000;
    PedalChain::from_description(rig(room)).process_block(&mut impulse);
    let peak = impulse[1..].iter().map(|s| s.unsigned_abs()).max().unwrap();
    eprintln!(
        "RSE studio: settled quiet 2000 -> {quiet}, loud 24000 -> {loud}; impulse tail peak 0 -> {peak} i16"
    );
    assert_eq!(quiet, 2_000);
    assert!(loud > quiet && loud < 16_000);
    assert!(peak > 100);
    let bypass = room.replace("<Parameters>", "<Bypass/><Parameters>");
    let board = rig(&format!("{dynamics}{bypass}"));
    assert!(board[0].enabled && !board[1].enabled);
    assert!(map_gear("M99_StudioReverbUnknown", &Knobs::parse("")).is_none());
}

#[test]
fn rse_graphic_eq_groups_bands_not_switches_or_master_level() {
    let knobs = Knobs::parse("1 0 0   0 0.5 1   1 1 1 1   0 0 0");
    let PedalDescription::Eq(eq) = map_gear("M08_GraphicEQ10Band", &knobs).unwrap() else {
        panic!()
    };
    assert_eq!(
        (eq.low_gain_db, eq.mid_gain_db, eq.high_gain_db),
        (0.0, 12.0, -12.0)
    );
    let knobs = Knobs::parse("0.5 0.5 0.5 0.5 0.5 0.5 0.5 1");
    assert_eq!(
        map_gear("E30_EqGEq", &knobs),
        Some(PedalDescription::Eq(EqParams::default()))
    );
}

#[test]
fn rse_unsupported_or_excessive_gear_never_applies_an_empty_or_partial_board() {
    let slots = "<Effect id='New Model'/><Effect id='Fender Twin'><Bypass/></Effect>";
    let make = |slots: &str| {
        format!(
            "<GPIF><Tracks><Track><Sounds><Sound><RSE><EffectChain>{slots}</EffectChain></RSE></Sound></Sounds></Track></Tracks></GPIF>"
        )
    };
    let tone = track_sounds(&make(slots), 1).pop().unwrap().tone.unwrap();
    assert!(tone.chain().is_none());
    assert!(
        tone.bypassed_chain().is_none(),
        "an active unknown model is not dry"
    );
    assert_eq!(tone.slots[0].name, "New Model");
    for slots in ["<Effect/>", "<Effect id='Unknown'><Bypass/></Effect>"] {
        let sound = track_sounds(&make(slots), 1).pop().unwrap();
        assert!(sound.tone.and_then(|t| t.bypassed_chain()).is_none());
    }
    let too_many = track_sounds(&make(&"<Effect id='Delay'/>".repeat(17)), 1)
        .pop()
        .unwrap()
        .tone
        .unwrap();
    assert!(matches!(too_many.issue, Some(Issue::TooManySlots)) && too_many.chain().is_none());
    let malformed = track_sounds("<broken", 1).pop().unwrap().tone.unwrap();
    assert!(matches!(malformed.issue, Some(Issue::Unreadable)) && malformed.chain().is_none());
}

#[test]
fn rse_render_distinguishes_two_authored_amps_for_the_same_gm_track() {
    use crate::backend::offline::{RENDER_RATE, factory_preset, render};
    let sine: Vec<f32> = (0..RENDER_RATE)
        .map(|i| (std::f32::consts::TAU * 110.0 * i as f32 / RENDER_RATE as f32).sin())
        .collect();
    let third_db = |chain| {
        let out = render(chain, &sine);
        // Exactly 55 cycles in the settled half second. Relative H3, not loudness.
        let magnitude = |f: f64| {
            out[out.len() / 2..]
                .iter()
                .enumerate()
                .map(|(i, &v)| {
                    let (s, c) =
                        (std::f64::consts::TAU * f * i as f64 / RENDER_RATE as f64).sin_cos();
                    (s * v as f64, c * v as f64)
                })
                .fold((0.0, 0.0), |(a, b), (s, c)| (a + s, b + c))
        };
        let (a, b) = magnitude(330.0);
        let (c, d) = magnitude(110.0);
        20.0 * (a.hypot(b) / c.hypot(d)).log10()
    };
    let through_file = |model: &str| {
        let xml = DEMO
            .replace("Guitars;Stage;User", "Guitars;Clean;Factory")
            .replace("Fender Twin", model);
        let score = load_score_bytes(&zip_score(&xml), None).unwrap();
        assert_eq!(score.tracks[0].program, 27);
        third_db(score.tracks[0].file_tone.as_ref().unwrap().chain().unwrap())
    };
    let gm = third_db(factory_preset("Pop Clean").unwrap().pedals);
    let clean = through_file("Fender Twin");
    let lead = through_file("Mesa");
    eprintln!(
        "RSE 110 Hz, -20 dBFS RMS: H3 dBc GM={gm:.2}, file Twin={clean:.2}, file Mesa={lead:.2}"
    );
    assert!(gm.is_finite() && clean.is_finite() && lead > -30.0 && lead - clean > 30.0);
}

/// Aggregate counts only. Point at originals, not the directory of rewrites.
#[test]
#[ignore = "local tabs only; set GVA_RSE_SAMPLE"]
fn rse_local_coverage() {
    let dir = std::env::var_os("GVA_RSE_SAMPLE").expect("set GVA_RSE_SAMPLE");
    let mut dirs = vec![PathBuf::from(dir)];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        for e in dir.read_dir().unwrap() {
            let e = e.unwrap();
            let t = e.file_type().unwrap();
            let p = e.path();
            if t.is_dir() {
                dirs.push(p);
            } else if t.is_file()
                && p.extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| x.eq_ignore_ascii_case("gp") || x.eq_ignore_ascii_case("gpx"))
            {
                files.push(p);
            }
        }
    }
    files.sort();
    let (mut tracks, mut available, mut mapped, mut bypassed, mut slots, mut partial, mut errors) =
        (0, 0, 0, 0, 0, 0, 0);
    let mut dry_templates = 0;
    let (mut guitar_bass, mut guitar_bass_available) = (0, 0);
    let mut names = BTreeMap::new();
    let mut unknown = BTreeMap::new();
    let (mut paired, mut events, mut program_changes) = (0, 0, 0);
    let (mut old_time, mut new_time) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    for (i, p) in files.iter().enumerate() {
        let bytes = std::fs::read(p).unwrap();
        let ext = p.extension().and_then(|e| e.to_str());
        // Same bytes in memory, alternate order to avoid always warming the
        // allocator/caches for the same side. Exclude disk and timeline build.
        let read = |old| {
            let start = std::time::Instant::now();
            let score = if old {
                pre_rse_score(&bytes, ext)
            } else {
                load_score_bytes(&bytes, ext).ok()
            };
            (score, start.elapsed())
        };
        let (baseline, current) = if i % 2 == 0 {
            (read(true), read(false))
        } else {
            let current = read(false);
            (read(true), current)
        };
        let Some(score) = current.0 else {
            errors += 1;
            continue;
        };
        if let Some(old) = baseline.0 {
            use crate::shared::tab::timeline::Timeline;
            assert!(old.tracks.iter().all(|t| t.file_tone.is_none()));
            assert!(
                old.sync_points == score.sync_points && old.backing_audio == score.backing_audio
            );
            assert_eq!(old.tracks.len(), score.tracks.len());
            for (a, b) in old.tracks.iter().zip(&score.tracks) {
                assert!(a.tuning == b.tuning && a.capo == b.capo && a.percussion == b.percussion);
                program_changes += usize::from(a.program != b.program);
            }
            let a = Timeline::build(&old);
            let b = Timeline::build(&score);
            assert!(
                a.occurrences == b.occurrences && a.events == b.events,
                "playback events changed"
            );
            events += a.events.len();
            paired += 1;
            old_time += baseline.1;
            new_time += current.1;
        }
        for track in score.tracks {
            tracks += 1;
            let strings = !track.percussion && (24..=39).contains(&track.program);
            guitar_bass += strings as usize;
            let Some(tone) = track.file_tone else {
                continue;
            };
            let active = tone.chain().is_some();
            dry_templates += usize::from(tone.bypassed_chain().is_some());
            available += active as usize;
            guitar_bass_available += (active && strings) as usize;
            partial += (active && tone.slots.iter().any(|s| s.pedal.is_none())) as usize;
            for slot in tone.slots {
                slots += 1;
                *names.entry(slot.name.clone()).or_insert(0) += 1;
                if slot.pedal.is_some() {
                    mapped += 1;
                } else {
                    *unknown.entry(slot.name).or_insert(0usize) += 1;
                }
                bypassed += !slot.enabled as usize;
            }
        }
    }
    eprintln!(
        "RSE files={} errors={errors} tracks={tracks} active_file_boards={available} dry_templates={dry_templates} partial={partial} guitar_bass={guitar_bass_available}/{guitar_bass} mapped_slots={mapped}/{slots} bypassed={bypassed} distinct_ids={} unknown_ids={}",
        files.len(),
        names.len(),
        unknown.len()
    );
    eprintln!(
        "RSE paired files={paired}, identical playback events={events}, MIDI programs from file replacing guesses={program_changes}, in-memory load totals old={:.1}ms new={:.1}ms",
        old_time.as_secs_f64() * 1000.0,
        new_time.as_secs_f64() * 1000.0
    );
    let mut unknown: Vec<_> = unknown.into_iter().collect();
    unknown.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    for (name, n) in unknown.into_iter().take(20) {
        eprintln!("RSE unmapped: {n:4} {name}");
    }
    assert!(!files.is_empty() && errors == 0 && tracks > 0);
}
