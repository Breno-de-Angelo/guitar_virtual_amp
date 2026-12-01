use super::*;
use crate::shared::tab::repository::TrackInfo;
use crate::transcribe::separation::{CANCELLED, ROFORMER_CHECKPOINT, ROFORMER_CONFIG, Roformer};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "gva Xe's test {}-{}",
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

fn sw_at(root: &Path) -> Separator {
    let dir = root.join("models/bs_roformer_sw");
    Separator::BsRoformer(Roformer {
        python: "/bin/sh".into(),
        runner: root.join("fake runner.sh"),
        msst: root.join("msst"),
        config: dir.join(ROFORMER_CONFIG),
        checkpoint: dir.join(ROFORMER_CHECKPOINT),
    })
}

fn wav(path: &Path, spec: WavSpec, samples: &[f32]) {
    let mut w = WavWriter::create(path, spec).unwrap();
    for &v in samples {
        match spec.sample_format {
            SampleFormat::Float => w.write_sample(v),
            SampleFormat::Int => w.write_sample((v * 32767.0) as i16),
        }
        .unwrap();
    }
    w.finalize().unwrap();
}

#[test]
fn needs_requested_sw_and_complete_install_even_when_forced() {
    let tmp = Scratch::new();
    let sw = sw_at(&tmp.0);
    let dir = tmp.0.join("models").join(DIR);
    fs::create_dir_all(&dir).unwrap();
    let pick = |wanted, mode: Option<&str>| candidate(&sw, wanted, mode.map(std::ffi::OsStr::new));
    for file in [CONFIG, "weights.ckpt.part", CHECKPOINT] {
        assert_eq!(pick(true, None), None);
        assert_eq!(pick(true, Some("sw+xe")), None);
        fs::write(dir.join(file), if file == CHECKPOINT { "" } else { "fixture" }).unwrap();
    }
    assert_eq!(pick(true, None), None); // empty final name
    fs::write(dir.join(CHECKPOINT), "fixture").unwrap();
    let Some(Separator::BsRoformer(xe)) = pick(true, None) else { panic!("not discovered") };
    let Separator::BsRoformer(base) = &sw else { unreachable!() };
    assert_eq!(xe, Roformer { config: dir.join(CONFIG), checkpoint: dir.join(CHECKPOINT), ..base.clone() });
    assert_eq!(pick(true, Some("sw+xe")), Some(Separator::BsRoformer(xe)));
    for mode in ["0", "sw", "typo"] {
        assert_eq!(pick(true, Some(mode)), None);
    }
    assert_eq!(pick(false, Some("sw+xe")), None);
    assert_eq!(candidate(&Separator::Demucs("demucs".into()), true, Some("sw+xe".as_ref())), None);
}

#[test]
fn only_marked_sidecars_with_plain_or_split_vocals_request_the_pass() {
    let baseline = "bs-roformer sw (msst) + unrelated split";
    let mut meta =
        TabMetadata { separation: baseline.into(), tracks: vec![TrackInfo::default()], ..Default::default() };
    let mut stems = TrackStems { base: Stems { dir: "sw".into() }, blend: None };
    for label in ["vocals", "vocals (lead)", "vocals (backing)"] {
        meta.tracks[0].stem = label.into();
        assert!(!requested_by(&meta)); // older tab, even if Xe is installed now
        stems.blend = Some("chosen.wav".into());
        stems.record_recipe(&mut meta.separation);
        stems.record_recipe(&mut meta.separation);
        assert_eq!(meta.separation, format!("{baseline} + {RECIPE}"));
        assert!(requested_by(&meta));
        assert_eq!(stems.path("vocals"), Path::new("chosen.wav"));
        meta.tracks[0].stem = "guitar".into();
        assert!(!requested_by(&meta));
        stems.blend = None;
        stems.record_recipe(&mut meta.separation);
        assert_eq!(meta.separation, format!("{baseline} + {RECIPE}"));
        meta.separation = baseline.into();
        assert_eq!(stems.path("vocals"), Path::new("sw").join("vocals.wav"));
    }
    meta.tracks[0].stem = "vocals".into();
    meta.separation = format!("{baseline} + not {RECIPE}");
    assert!(!requested_by(&meta));
}

#[test]
fn signed_unclipped_interleaved_float_mean_is_exact() {
    let tmp = Scratch::new();
    let (sw, xe, dst) = (tmp.0.join("sw.wav"), tmp.0.join("xe.wav"), tmp.0.join("blend.wav"));
    let tiny = f32::from_bits(1); // halving each input before adding would lose this sample
    wav(&sw, SPEC, &[-0.75, -2.0, 3.0, tiny]);
    wav(&xe, SPEC, &[0.25, -1.0, 0.5, tiny]);
    average(float_wav(&sw).unwrap(), float_wav(&xe).unwrap(), &dst, &AtomicBool::new(false)).unwrap();
    let y: Vec<f32> = float_wav(&dst).unwrap().into_samples().collect::<Result<_, _>>().unwrap();
    assert_eq!(y, [-0.25, -1.5, 1.75, tiny]);
}

#[test]
fn invalid_or_cancelled_blend_never_publishes_partial_audio() {
    let tmp = Scratch::new();
    let (sw, xe, dst) = (tmp.0.join("sw.wav"), tmp.0.join("xe.wav"), tmp.0.join("blend.wav"));
    wav(&sw, SPEC, &[1.0, 2.0, 3.0, f32::MAX]);
    fs::write(&dst, b"previous output").unwrap();
    let blend = |cancel| -> BlendResult<()> {
        average(float_wav(&sw)?, float_wav(&xe)?, &dst, &AtomicBool::new(cancel))
    };
    let intact = || {
        assert_eq!(fs::read(&dst).unwrap().as_slice(), b"previous output");
        assert!(!dst.with_extension("wav.part").exists());
    };
    let pcm = WavSpec { sample_format: SampleFormat::Int, bits_per_sample: 16, ..SPEC };
    for (spec, samples) in [
        (WavSpec { sample_rate: 48000, ..SPEC }, vec![0.0; 4]),
        (WavSpec { channels: 1, ..SPEC }, vec![0.0; 4]),
        (pcm, vec![0.0; 4]),
        (SPEC, vec![]),
        (SPEC, vec![0.0; 2]),
        (SPEC, vec![0.0, 0.0, 0.0, f32::NAN]),
        (SPEC, vec![0.0, 0.0, 0.0, f32::INFINITY]),
        (SPEC, vec![0.0, 0.0, 0.0, f32::MAX]),
    ] {
        wav(&xe, spec, &samples);
        assert!(blend(false).is_err());
        intact();
    }
    wav(&xe, SPEC, &[0.0; 4]);
    assert_eq!(blend(true).unwrap_err().to_string(), CANCELLED);
    intact();
    let size = fs::metadata(&xe).unwrap().len();
    fs::OpenOptions::new().write(true).open(&xe).unwrap().set_len(size - 4).unwrap();
    assert!(blend(false).is_err()); // matching headers, missing final sample
    intact();
}

#[cfg(unix)]
#[test]
fn fake_runner_uses_one_mix_pass_keeps_other_stems_and_handles_retry_and_cancel() {
    let tmp = Scratch::new();
    let root = &tmp.0;
    let sw = sw_at(root);
    let dir = root.join("models").join(DIR);
    fs::create_dir_all(&dir).unwrap();
    for f in [CONFIG, CHECKPOINT] {
        fs::write(dir.join(f), "fixture").unwrap();
    }
    let pcm = WavSpec { sample_format: SampleFormat::Int, bits_per_sample: 16, ..SPEC };
    let song = root.join("source.wav");
    wav(&song, pcm, &[0.1; 4]);
    wav(&root.join("sw.wav"), SPEC, &[-0.75; 4]);
    wav(&root.join("xe.wav"), SPEC, &[0.25; 4]);
    wav(&root.join("short.wav"), SPEC, &[0.25; 2]);
    // Stand in for the installed Python + script, not for run_tool or its
    // progress/cancel transport. Reject alternate inputs or inference flags.
    fs::write(
        root.join("fake runner.sh"),
        r#"set -eu
here=${0%/*}
[ "$1" = --msst ] && [ "$2" = "$here/msst" ] && [ "$3" = --config ] && [ "$5" = --checkpoint ] || exit 2
config=$4; ckpt=$6; shift 6
device=auto
if [ "$1" = --device ]; then device=$2; shift 2; [ "$device" = cpu ]; fi
[ "$#" = 2 ] && [ "${1##*/}" = input_44k.wav ] || exit 2
work=${1%/*}; mode=${work##*/}; out=$2
mkdir -p "$out"
case ${ckpt##*/} in
  BS-Rofo-SW-Fixed.ckpt)
    printf 'sw\n' >> "$work/calls"
    for s in guitar bass drums piano other; do cp "$1" "$out/$s.wav"; done
    cp "$here/sw.wav" "$out/vocals.wav"; exit 0 ;;
esac
[ "$config" = "$here/models/vocal_isolation/bs_leap_xe_voc_unwa_config.yaml" ]
[ "$ckpt" = "$here/models/vocal_isolation/bs_leap_xe_voc_unwa.ckpt" ]
printf 'xe-%s\n' "$device" >> "$work/calls"
case "$mode:$device" in
  fail:*) exit 7 ;;
  missing:*) cp "$here/xe.wav" "$out/vocals.wav.part"; exit 0 ;;
  short:*) cp "$here/short.wav" "$out/vocals.wav"; exit 0 ;;
  pcm:*) cp "$here/source.wav" "$out/vocals.wav"; exit 0 ;;
  retry:auto|stale:auto|cancel:auto)
    cp "$here/xe.wav" "$out/vocals.wav"
    printf '%s\n' '75%|' 'CUDA out of memory' >&2; sleep 0.25; exit 1 ;;
  stale:cpu) exit 0 ;;
  cancel:cpu) printf '%s\n' '95%|' >&2; exec sleep 3 ;;
  retry:cpu) printf '%s\n' '5%|' >&2; sleep 0.25 ;;
esac
cp "$here/xe.wav" "$out/vocals.wav"
cp "$here/xe.wav" "$out/guitar.wav"
"#,
    )
    .unwrap();
    for mode in ["baseline", "ok", "retry", "fail", "missing", "short", "pcm", "stale", "cancel"] {
        let work = root.join(mode);
        let xe = candidate(&sw, mode != "baseline", None);
        let mut shown = vec![];
        let cancel = AtomicBool::new(false);
        let result = separate_selected(
            &sw,
            &song,
            &work,
            xe.as_ref(),
            &mut |p| {
                shown.push(p);
                if mode == "cancel" && p > 0.9 && p < 1.0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
        );
        let calls = match mode {
            "baseline" => "sw\n",
            "retry" | "stale" | "cancel" => "sw\nxe-auto\nxe-cpu\n",
            _ => "sw\nxe-auto\n",
        };
        assert_eq!(fs::read_to_string(work.join("calls")).unwrap(), calls, "{mode}");
        assert!(shown.windows(2).all(|p| p[0] <= p[1]), "{mode}: {shown:?}");
        if mode == "retry" {
            assert!(shown.contains(&(0.5 + 0.48 * 0.75)), "lost first-attempt progress: {shown:?}");
        }
        if mode == "cancel" {
            assert_eq!(result.unwrap_err(), CANCELLED);
            assert!(!work.join(DIR).join("sw_xe.wav").exists());
            continue;
        }
        let stems = result.unwrap();
        assert_eq!(shown.last(), Some(&1.0));
        let applied = matches!(mode, "ok" | "retry");
        let base = work.join("bs_roformer_sw");
        let mut name = sw.name();
        stems.record_recipe(&mut name);
        assert_eq!(recorded(&name), applied, "{mode}");
        assert_eq!(stems.path("vocals") != base.join("vocals.wav"), applied);
        let y: Vec<f32> =
            float_wav(&stems.path("vocals")).unwrap().into_samples().collect::<Result<_, _>>().unwrap();
        assert_eq!(y, [if applied { -0.25 } else { -0.75 }; 4]);
        assert_eq!(fs::read(base.join("vocals.wav")).unwrap(), fs::read(root.join("sw.wav")).unwrap());
        for s in ["guitar", "bass", "drums", "piano", "other"] {
            assert_eq!(stems.path(s), base.join(format!("{s}.wav")));
            assert_eq!(fs::read(stems.path(s)).unwrap(), fs::read(work.join(MIX_WAV)).unwrap());
        }
    }
}
