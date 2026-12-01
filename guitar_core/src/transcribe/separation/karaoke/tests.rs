use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "gva karaoke {}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sw(root: &Path) -> Separator {
    Separator::BsRoformer(Roformer {
        python: "/bin/sh".into(),
        runner: root.join("runner.sh"),
        msst: root.join("msst"),
        config: root.join("models/bs_roformer_sw/BS-Rofo-SW-Fixed.yaml"),
        checkpoint: root.join("models/bs_roformer_sw/BS-Rofo-SW-Fixed.ckpt"),
    })
}

fn legacy(root: &Path) -> LeadRhythm {
    // Discover through the real installer layout so the metadata name and target
    // are the production values. Only substitute the fixture process/runner.
    let (python, runner, msst) = Roformer::in_tools_code(root);
    let dir = root.join("models").join(super::super::BACKING_VOCALS_DIR);
    for p in [
        python,
        runner,
        msst.join("utils/model_utils.py"),
        dir.join(super::super::BACKING_VOCALS_CONFIG),
        dir.join(super::super::BACKING_VOCALS_CHECKPOINT),
    ] {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "fixture").unwrap();
    }
    let mut model = LeadRhythm::vocals_in_tools(root).unwrap();
    model.python = "/bin/sh".into();
    model.runner = root.join("runner.sh");
    model
}

#[test]
fn selection_respects_assets_separator_override_and_recorded_architecture() {
    let tmp = Scratch::new();
    let sw = sw(&tmp.0);
    let legacy = legacy(&tmp.0);
    let demucs = Separator::Demucs("demucs".into());
    let pick = |sep: &Separator, mode: Option<&str>, name: Option<&str>| {
        let m = select(sep, mode, name, Some(legacy.clone()));
        m.map(|m| (m.direct.is_some(), m.legacy.is_some()))
    };
    let dir = tmp.0.join("models").join(DIR);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join(CONFIG), "cfg").unwrap();
    fs::write(dir.join(CHECKPOINT), "").unwrap();
    assert_eq!(pick(&sw, Some("becruily"), None), Some((false, true)));
    assert!(select(&sw, None, None, None).is_none());
    assert!(pick(&sw, None, Some(DIRECT)).is_none());
    fs::write(dir.join(CHECKPOINT), "weights").unwrap();
    for mode in [None, Some("becruily"), Some("auto")] {
        assert_eq!(pick(&sw, mode, None), Some((true, true)));
        assert_eq!(pick(&demucs, mode, None), Some((false, true)));
    }
    assert_eq!(pick(&sw, Some("aufr33"), None), Some((false, true)));
    assert!(pick(&sw, Some("0"), Some(DIRECT)).is_none());
    assert!(pick(&sw, Some("0"), None).is_none());
    assert_eq!(
        pick(&sw, Some("aufr33"), Some(&format!("{} + {DIRECT}", sw.name()))),
        Some((true, false))
    );
    for name in [legacy.name(), "", &format!("not {DIRECT}")] {
        assert_eq!(pick(&sw, Some("becruily"), Some(name)), Some((false, true)));
    }
    assert!(pick(&demucs, Some("becruily"), Some(DIRECT)).is_none());
    assert!(select(&sw, Some("aufr33"), None, None).is_none());
}

#[cfg(unix)]
#[test]
fn reuses_prepared_mix_and_resolved_total_retries_only_failures() {
    use super::super::vocal_isolation::separate_for_tracks;
    use crate::shared::tab::repository::{TabMetadata, TrackInfo};
    let tmp = Scratch::new();
    let root = &tmp.0;
    let sw = sw(root);
    let aufr = legacy(root);
    let dir = root.join("models").join(DIR);
    fs::create_dir(&dir).unwrap();
    for f in [CONFIG, CHECKPOINT] {
        fs::write(dir.join(f), "fixture").unwrap();
    }
    let wav = |name: &str, values: &[f32]| {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: ROFORMER_RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut w = hound::WavWriter::create(root.join(name), spec).unwrap();
        for &v in values {
            w.write_sample(v).unwrap();
        }
        w.finalize().unwrap();
    };
    wav("mix.wav", &[0.875; 4]);
    wav("total.wav", &[0.25, -0.5, 0.125, 0.25]);
    wav("direct.wav", &[0.75, -0.25, -0.75, -0.5]);
    wav("legacy.wav", &[0.125; 4]);
    wav("short.wav", &[0.5; 2]);
    fs::write(root.join("runner.sh"), r#"set -eu
here=${0%/*}; [ "$1" = --msst ]; shift 2
family=bs_roformer
if [ "$1" = --model-type ]; then family=$2; shift 2; fi
[ "$1" = --config ] && [ "$3" = --checkpoint ]; cfg=$2; ckpt=$4; shift 4
dev=auto
if [ "$1" = --device ]; then dev=$2; shift 2; fi
[ "$#" = 2 ]; input=$1; out=$2; work=${input%/*}; mode=${work##*/}; mkdir -p "$out"
case ${ckpt##*/} in
  BS-Rofo-SW-Fixed.ckpt)
    echo sw >> "$work/calls"; [ "$input" = "$work/input_44k.wav" ];
    for s in vocals guitar drums bass; do cp "$here/total.wav" "$out/$s.wav"; done ;;
  bs_karaoke_becruily.ckpt)
    echo "direct-$dev" >> "$work/calls"; [ "$family" = bs_roformer ]; [ "$cfg" = "$here/models/becruily_karaoke/bs_karaoke_becruily_config.yaml" ];
    [ "$input" = "$work/input_44k.wav" ]; cmp "$input" "$here/mix.wav"
    case "$mode:$dev" in
      broken:*|replay-broken:*) exit 3 ;;
      quiet:*) cp "$here/total.wav" "$out/Vocals.wav" ;;
      short:*) cp "$here/short.wav" "$out/Vocals.wav" ;;
      retry:auto|stale:auto) cp "$here/direct.wav" "$out/Vocals.wav"; echo 'CUDA out of memory' >&2; exit 1 ;;
      stale:cpu) : ;;
      cancel:*) echo '75%|' >&2; exec sleep 3 ;;
      *) cp "$here/direct.wav" "$out/Vocals.wav" ;;
    esac ;;
  mbr_karaoke_aufr33_viperx.ckpt)
    echo legacy >> "$work/calls"; [ "$family" = mel_band_roformer ]; cmp "$input" "$here/total.wav";
    cp "$here/legacy.wav" "$out/karaoke.wav" ;;
  *) exit 2 ;;
esac
"#).unwrap();
    for (mode, calls) in [
        ("ok", "direct-auto\n"),
        ("quiet", "direct-auto\n"),
        ("retry", "direct-auto\ndirect-cpu\n"),
        ("broken", "direct-auto\nlegacy\n"),
        ("short", "direct-auto\nlegacy\n"),
        ("stale", "direct-auto\ndirect-cpu\nlegacy\n"),
        ("cancel", "direct-auto\n"),
        ("replay-broken", "direct-auto\n"),
        ("old", "legacy\n"),
    ] {
        let work = root.join(mode);
        let cancel = AtomicBool::new(false);
        let stems = separate_for_tracks(&sw, &root.join("mix.wav"), &work, false, &mut |_| {}, &cancel).unwrap();
        let mut meta = TabMetadata {
            separation: sw.name(),
            tracks: vec![TrackInfo {
                stem: "vocals (lead)".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(stems.check_vocal_rebuild(&meta, &sw).is_ok());
        meta.separation
            .push_str(" + all-vocals: sw+xe (Leap Xe, 50:50 waveform)");
        assert!(stems.check_vocal_rebuild(&meta, &sw).is_err()); // lost Xe: don't overwrite audio/provenance
        let replay = match mode {
            "old" => Some(aufr.name()),
            "replay-broken" => Some(DIRECT),
            _ => None,
        };
        let plan = select(&sw, None, replay, Some(aufr.clone())).unwrap();
        let mut shown = vec![];
        let result = plan.split(
            &stems,
            &work,
            &mut |p| {
                shown.push(p);
                if mode == "cancel" {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
        );
        assert_eq!(
            fs::read_to_string(work.join("calls")).unwrap(),
            format!("sw\n{calls}"),
            "{mode}"
        );
        assert!(shown.windows(2).all(|s| s[0] <= s[1]));
        match mode {
            "cancel" => assert_eq!(result.err().as_deref(), Some(super::super::CANCELLED)),
            "replay-broken" => assert!(result.is_err()),
            "quiet" => assert!(result.unwrap().is_none()), // never retry the classifier's negative
            _ => {
                let (l, b, name) = result.unwrap().unwrap();
                assert_eq!(shown.last(), Some(&1.0));
                if mode == "ok" || mode == "retry" {
                    assert_eq!(name, DIRECT);
                    assert_eq!(l.samples, [0.25, -0.625]);
                    assert_eq!(b.samples, [-0.375, 0.8125]); // mid(total - lead), NOT mid(mix - lead)
                } else {
                    assert_eq!(name, aufr.name());
                    assert_eq!(l.samples, [0.125; 2]);
                    assert_eq!(b.samples, [-0.25, 0.0625]);
                }
            }
        }
    }
}
