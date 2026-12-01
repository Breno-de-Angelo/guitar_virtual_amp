//! Optional, synthetic scheduling measurement. Both paths match the same
//! 250 songs against the same 20k-file index and check the existing files.
//! The timed UI path only dispatches and polls; it never waits for the disk.

use super::*;

#[test]
#[ignore = "measure local matching on a synthetic large library"]
fn ready_filter_worker_latency() {
    let tag = crate::tone3000::client::random_token(12).unwrap();
    let root = std::env::temp_dir().join(format!("gva-ready-bench-{tag}"));
    std::fs::create_dir(&root).unwrap();
    let mut files: Vec<_> = (0..20_000)
        .map(|i| root.join(format!("Unrelated {i}.gp5")))
        .collect();
    let mut links = BTreeMap::new();
    let tracks: Vec<_> = (0..250)
        .map(|i| {
            let title = format!("Study {i:03}");
            if i % 25 == 24 {
                let path = root.join(format!("{title}.gp5"));
                std::fs::write(&path, b"fixture").unwrap();
                files[i] = path;
            } else if i % 50 == 0 {
                let path = root.join(format!("own-{i}.gp"));
                std::fs::write(&path, b"fixture").unwrap();
                links.insert(title.clone(), path);
            }
            Track {
                id: Some(title.clone()),
                name: title,
                kind: "track".into(),
                ..Default::default()
            }
        })
        .collect();
    let index = Arc::new(LibraryIndex::new(files));
    let ctx = egui::Context::default();
    let mut direct_ms = Vec::new();
    let mut dispatch_ms = Vec::new();
    let mut elapsed_ms = Vec::new();
    for run in 0..6 {
        let start = Instant::now();
        let direct: Vec<_> = tracks
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                Candidate::from_track(t, &links)
                    .existing_tab(&index)
                    .cloned()
                    .map(|p| (i, p))
            })
            .collect();
        let direct_time = start.elapsed();
        let mut state = ReadyTabs::default();
        let start = Instant::now();
        state.update(&tracks, &links, &index, &ctx);
        let dispatch_time = start.elapsed();
        while state.still_checking() {
            state.poll();
            std::thread::sleep(Duration::from_micros(100));
        }
        let total = start.elapsed();
        let worker: Vec<_> = state
            .rows
            .iter()
            .map(|r| (r.index, r.path.clone()))
            .collect();
        assert_eq!(worker, direct);
        assert_eq!(worker.len(), 15);
        if run != 0 {
            direct_ms.push(direct_time.as_secs_f64() * 1000.0);
            dispatch_ms.push(dispatch_time.as_secs_f64() * 1000.0);
            elapsed_ms.push(total.as_secs_f64() * 1000.0);
        }
    }
    for v in [&mut direct_ms, &mut dispatch_ms, &mut elapsed_ms] {
        v.sort_by(f64::total_cmp);
    }
    println!(
        "250 songs x 20,000 file entries; 15 identical matches. Median of five after one warm-up: synchronous scan {:.3} ms, filter dispatch {:.3} ms, worker end-to-end {:.3} ms.",
        direct_ms[2], dispatch_ms[2], elapsed_ms[2]
    );
    std::fs::remove_dir_all(root).unwrap();
}
