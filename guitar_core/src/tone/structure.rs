//! Development-only structure ablation. Replay any completed pluck dump from
//! `eval_tone` against the same DI items in `GVA_TONE_MANIFEST`:
//!
//! ```text
//! GVA_TONE_DUMP=<dump> GVA_TONE_MANIFEST=<manifest> \
//!   cargo test --release --workspace --exclude guitar_android eval_structure_bank -- --ignored --nocapture
//! ```
//! Each rig gets its own amplitude-pooled cabinet from the observed target and
//! stand-in only; the player DI is used to score, never to rank the proxy fits.
//! The DI-selection oracle is an upper bound, not a shipping preset selector.

use super::{Candidate, REFERENCE_LEVEL};
use crate::shared::pedals::{
    AmpParams, AmpVoicing, EqParams, PedalDescription as Pedal, PedalInstance,
};

const TIGHT: EqParams = EqParams {
    low_gain_db: -6.0,
    mid_gain_db: 6.0,
    high_gain_db: 0.0,
};
const WARM: EqParams = EqParams {
    low_gain_db: 0.0,
    mid_gain_db: 0.0,
    high_gain_db: -6.0,
};

/// The fitted base first, then unscored alternatives. Edits keep the fitted
/// input level; independent amp and dry controls use the live reference level.
/// The matching cabinet comes later and is not part of these pedal lists.
pub(super) fn candidates(base: &Candidate) -> Vec<Candidate> {
    let mut bank = vec![base.clone()];
    let mut add = |label: String, pedals: Vec<PedalInstance>, level: f32| {
        if !bank.iter().any(|c| c.level == level && c.pedals == pedals) {
            bank.push(Candidate {
                label,
                pedals,
                level,
                distance: f32::INFINITY, // Unscored, not a perfect match.
                eq_db: vec![],
                eq_hz: vec![],
            });
        }
    };

    for (removed, cut_comp, cut_reverb) in [
        ("compressor", true, false),
        ("reverb", false, true),
        ("compressor and reverb", true, true),
    ] {
        let mut pedals = base.pedals.clone();
        pedals.retain(|p| match p.description {
            Pedal::Compressor(_) => !cut_comp,
            Pedal::Reverb(_) => !cut_reverb,
            _ => true,
        });
        add(format!("{} - {removed}", base.label), pedals, base.level);
    }

    let first_drive = base
        .pedals
        .iter()
        .position(|p| matches!(p.description, Pedal::Distortion(_) | Pedal::Amp(_)));
    // If a non-template chain has a compressor after the drive, there is no
    // such insertion point without moving one of the fitted pedals.
    if let Some(i) = first_drive
        && !base.pedals[i..]
            .iter()
            .any(|p| matches!(p.description, Pedal::Compressor(_)))
    {
        for (name, eq) in [("tight", TIGHT), ("warm", WARM)] {
            let mut pedals = base.pedals.clone();
            pedals.insert(i, Pedal::Eq(eq).into());
            let label = format!("{} + {name} pre-EQ", base.label);
            add(label.clone(), pedals.clone(), base.level);
            pedals.retain(|p| !matches!(p.description, Pedal::Reverb(_)));
            add(format!("{label} - reverb"), pedals, base.level);
        }
    }

    let ambience: Vec<_> = base
        .pedals
        .iter()
        .filter(|p| matches!(p.description, Pedal::Delay(_) | Pedal::Reverb(_)))
        .cloned()
        .collect();
    for voicing in [AmpVoicing::Clean, AmpVoicing::Crunch, AmpVoicing::Lead] {
        for gain in [0.7, 1.5, 3.0] {
            let amp = Pedal::Amp(AmpParams {
                voicing,
                gain,
                ..Default::default()
            });
            for (front, mut pedals) in [("flat", vec![]), ("tight", vec![Pedal::Eq(TIGHT).into()])]
            {
                pedals.push(amp.clone().into());
                let label = format!("amp {voicing:?} gain {gain}, {front} front");
                add(label.clone(), pedals.clone(), REFERENCE_LEVEL);
                if !ambience.is_empty() {
                    pedals.extend_from_slice(&ambience);
                    add(
                        format!("{label} + fitted ambience"),
                        pedals,
                        REFERENCE_LEVEL,
                    );
                }
            }
        }
    }
    add("dry + cabinet".into(), vec![], REFERENCE_LEVEL);
    bank
}

/// Compare starting fit, same rig without room, best proxy fit and unselectable
/// best player fit. Keeping this in an ignored test costs no app time or space.
#[test]
#[ignore]
fn eval_structure_bank() {
    use super::{
        eval::{load_48k, load_notes},
        eval_cabinet::read_dump,
        features, matching, pluck,
    };
    use crate::backend::offline::{RENDER_RATE, render_at};
    use std::{
        collections::BTreeMap,
        path::{Path, PathBuf},
    };

    #[derive(serde::Deserialize)]
    struct Fit {
        pedals: Vec<PedalInstance>,
        level: f32,
        excerpt: [usize; 2],
    }

    let (Some(dump), Some(manifest)) = (
        std::env::var_os("GVA_TONE_DUMP"),
        std::env::var_os("GVA_TONE_MANIFEST"),
    ) else {
        eprintln!("set GVA_TONE_DUMP and the matching GVA_TONE_MANIFEST");
        return;
    };
    let mut by_item: BTreeMap<String, Vec<(String, PathBuf)>> = BTreeMap::new();
    for entry in std::fs::read_dir(dump).unwrap() {
        let dir = entry.unwrap().path();
        if !dir.join("match.json").is_file() {
            continue;
        }
        let (id, group) = dir
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .rsplit_once('_')
            .expect("<item>_<group>");
        by_item
            .entry(id.to_owned())
            .or_default()
            .push((group.to_owned(), dir));
    }
    assert!(!by_item.is_empty(), "no complete case directories");
    let mut scores: BTreeMap<String, Vec<[f32; 4]>> = BTreeMap::new();
    for line in std::fs::read_to_string(manifest).unwrap().lines() {
        let fields: Vec<_> = line.split('\t').collect();
        if fields.len() < 3 || !(fields[2].ends_with("/DI") || fields[2].ends_with("directinput")) {
            continue;
        }
        let notes = Path::new(fields[1]);
        let id = notes.file_stem().unwrap().to_str().unwrap();
        let Some(cases) = by_item.remove(id) else {
            continue;
        };
        let di = load_48k(Path::new(fields[0]));
        let proxy = pluck::render(&load_notes(notes), di.len(), RENDER_RATE);
        for (group, dir) in cases {
            let fit: Fit =
                serde_json::from_slice(&std::fs::read(dir.join("match.json")).unwrap()).unwrap();
            let [s, e] = fit.excerpt;
            let base = Candidate {
                label: "fit".into(),
                pedals: fit.pedals,
                level: fit.level,
                distance: 0.0,
                eq_db: vec![],
                eq_hz: vec![],
            };
            let seen = read_dump(&dir.join("seen.wav"));
            let truth = read_dump(&dir.join("truth.wav"));
            let goal = features::Target::new(&seen, RENDER_RATE);
            // Fail loudly on a different take, wrong excerpt, or calibrated dump.
            assert!(
                render_at(base.pedals.clone(), &proxy[s..e], base.level)
                    == read_dump(&dir.join("proxy.wav")),
                "unpaired proxy {id} {group}"
            );
            assert!(
                render_at(base.pedals.clone(), &di[s..e], base.level)
                    == read_dump(&dir.join("player.wav")),
                "unpaired DI {id} {group}"
            );
            let without_room: Vec<_> = base
                .pedals
                .iter()
                .filter(|p| !matches!(p.description, Pedal::Reverb(_)))
                .cloned()
                .collect();
            let mut row = [f32::INFINITY; 4];
            let mut closest = f32::INFINITY;
            for (i, rig) in candidates(&base).iter().enumerate() {
                let y = render_at(rig.pedals.clone(), &proxy[s..e], rig.level);
                let distance = goal.compare(&y).distance;
                let (eq, hz) = goal.final_match_eq(&y);
                let ir = matching::ir_from_eq(&eq, &hz, RENDER_RATE);
                let player = render_at(rig.pedals.clone(), &di[s..e], rig.level);
                let score = features::plain_distance(
                    &truth,
                    &matching::convolve(&player, &ir),
                    RENDER_RATE,
                );
                if i == 0 {
                    row[0] = score;
                }
                if rig.level == base.level && rig.pedals == without_room {
                    row[1] = score;
                }
                if distance < closest {
                    closest = distance;
                    row[2] = score;
                }
                row[3] = row[3].min(score);
            }
            assert!(row.iter().all(|x| x.is_finite()));
            scores.entry(group).or_default().push(row);
        }
    }
    assert!(by_item.is_empty(), "some cases had no DI in manifest");
    for (g, rows) in scores {
        let n = rows.len();
        let m = [0, 1, 2, 3].map(|col| rows.iter().map(|r| r[col]).sum::<f32>() / n as f32);
        eprintln!(
            "{g} ({n}): pooled base {:.3}, without reverb {:.3}, proxy choice {:.3}, player oracle {:.3} dB",
            m[0], m[1], m[2], m[3]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tone::template::Settings;

    fn fitted() -> Candidate {
        Candidate {
            label: "fit".into(),
            pedals: Settings::start(AmpVoicing::Crunch)
                .with_delay(Some(317.0))
                .pedals(),
            level: 0.23,
            distance: 1.25,
            eq_db: vec![2.0],
            eq_hz: vec![800.0],
        }
    }

    fn contains(bank: &[Candidate], level: f32, pedals: &[PedalInstance]) -> bool {
        bank.iter()
            .any(|c| c.level == level && c.pedals.as_slice() == pedals)
    }

    #[test]
    fn fitted_edits_preserve_level_knobs_and_pedal_order() {
        let base = fitted(); // compressor, distortion, amp, delay, reverb
        let bank = candidates(&base);
        let p = &base.pedals;
        for stripped in [&p[1..], &p[..4], &p[1..4]] {
            assert!(contains(&bank, base.level, stripped));
        }
        for (low_gain_db, mid_gain_db, high_gain_db) in [(-6.0, 6.0, 0.0), (0.0, 0.0, -6.0)] {
            let eq = EqParams {
                low_gain_db,
                mid_gain_db,
                high_gain_db,
            };
            let mut shaped = base.pedals.clone();
            shaped.insert(1, Pedal::Eq(eq).into());
            assert!(contains(&bank, base.level, &shaped));
            shaped.pop(); // same edit without reverb; fitted delay remains
            assert!(contains(&bank, base.level, &shaped));
        }
    }

    #[test]
    fn reference_grid_is_bare_or_keeps_the_exact_fitted_tail() {
        let base = fitted();
        let bank = candidates(&base);
        assert_eq!(bank.len(), 45); // base + 3 removals + 4 EQ edits + 36 amps + dry
        assert!(contains(&bank, REFERENCE_LEVEL, &[]));
        for voicing in [AmpVoicing::Clean, AmpVoicing::Crunch, AmpVoicing::Lead] {
            for gain in [0.7, 1.5, 3.0] {
                let amp: PedalInstance = Pedal::Amp(AmpParams {
                    voicing,
                    gain,
                    ..Default::default()
                })
                .into();
                for mut chain in [vec![amp.clone()], vec![Pedal::Eq(TIGHT).into(), amp]] {
                    assert!(contains(&bank, REFERENCE_LEVEL, &chain));
                    chain.extend_from_slice(&base.pedals[3..]);
                    assert!(contains(&bank, REFERENCE_LEVEL, &chain));
                }
            }
        }
    }

    #[test]
    fn duplicate_chains_keep_the_original_fit_but_distinct_levels_survive() {
        let mut base = fitted();
        base.pedals = vec![
            Pedal::Amp(AmpParams {
                gain: 1.5,
                ..Default::default()
            })
            .into(),
        ];
        let bank = candidates(&base);
        assert!(contains(&bank, base.level, &base.pedals));
        assert!(contains(&bank, REFERENCE_LEVEL, &base.pedals));

        base.level = REFERENCE_LEVEL; // now the base also occurs in the amp grid
        let bank = candidates(&base);
        let first = &bank[0];
        assert_eq!(first.pedals, base.pedals);
        assert_eq!(first.level, base.level);
        assert_eq!(first.label, base.label);
        assert_eq!(first.distance, base.distance);
        assert_eq!(first.eq_db, base.eq_db);
        assert_eq!(first.eq_hz, base.eq_hz);
        assert_eq!(bank.len(), 20); // 18 amp fronts (including base), warm base, dry
        assert!(contains(
            &bank,
            base.level,
            &[Pedal::Eq(WARM).into(), base.pedals[0].clone()]
        ));
        for (i, c) in bank.iter().enumerate().skip(1) {
            assert!(!contains(&bank[..i], c.level, &c.pedals), "{}", c.label);
            assert_eq!(c.distance, f32::INFINITY);
            assert!(c.eq_db.is_empty() && c.eq_hz.is_empty());
        }
    }
}
