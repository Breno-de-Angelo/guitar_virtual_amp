#!/usr/bin/env python3
"""Compare the original pitch-only scorer with the current app, on identical audio.

Run from any directory: python3 scripts/bench_practice_timing.py. No devices,
recordings, network benchmark or checkout switch. Normal workspace Cargo build
prerequisites apply. The generated integration test exists only during the run.
"""

import json
from pathlib import Path
import shutil
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]
PRACTICE = Path("guitar_core/src/frontend/lib/practice.rs")
BASE = "319ac4c"


def main():
    # Only the scorer is historical. Both engines use today's *same* score,
    # pluck model, pedal render, latency, batch schedule and ground truth.
    original = subprocess.check_output(["git", "show", f"{BASE}:{PRACTICE.as_posix()}"], cwd=ROOT, text=True)
    original, sep, _ = original.partition("#[cfg(test)]\nmod tests {")
    assert sep, "expected the original practice scorer and its unit tests"
    fixture = (ROOT / PRACTICE.with_suffix("") / "holdout.rs").read_text(encoding="utf-8")
    timing = "Some(session.timing_marks())"
    assert fixture.count(timing) == 1, "fixture no longer has the expected timing observation"
    baseline = fixture.replace(timing, "{ let _ = session; None }").replace("fn practice_timing_holdout", "fn practice_timing_holdout_original")

    tests = ROOT / "guitar_core/tests"
    made_tests = not tests.exists()
    tests.mkdir(exist_ok=True)
    try:
        with tempfile.TemporaryDirectory(prefix="gva_timing_") as tmp:
            old = Path(tmp) / "original.rs"
            old.write_text(original + '\n#[path = "measured.rs"]\nmod measured;\n', encoding="utf-8")
            (old.parent / "measured.rs").write_text(baseline, encoding="utf-8")
            shutil.copyfile(ROOT / PRACTICE.with_suffix("") / "microphone_holdout.rs", old.parent / "microphone_holdout.rs")
            with tempfile.NamedTemporaryFile(dir=tests, prefix="timing_baseline_", suffix=".rs", delete=False,
                                             mode="w", encoding="utf-8") as driver:
                driver.write("#![allow(dead_code)]\npub use guitar_core::{backend, shared, tone};\n")
                driver.write(f"#[path = {json.dumps(old.as_posix(), ensure_ascii=False)}]\nmod practice;\n")
            try:
                subprocess.run(["cargo", "test", "--release", "--locked", "--workspace", "--exclude", "guitar_android",
                                "practice_timing_holdout", "--", "--include-ignored", "--test-threads=1", "--nocapture"],
                               cwd=ROOT, check=True)
            finally:
                Path(driver.name).unlink(missing_ok=True)
    finally:
        if made_tests and not any(tests.iterdir()):
            tests.rmdir()


if __name__ == "__main__":
    main()
