use super::*;

fn songs(n: usize) -> Vec<Track> {
    (0..n)
        .map(|i| Track {
            id: Some(format!("t{i}")),
            name: format!("Song {i}"),
            ..Default::default()
        })
        .collect()
}

/// Park a worker at its reply boundary without a timing-dependent slow disk.
fn held_run(end: usize) -> (Scan, Sender<Vec<ReadySong>>, Arc<AtomicBool>) {
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = crossbeam::channel::bounded(1);
    (
        Scan {
            cancel: cancel.clone(),
            progress: Arc::new(AtomicUsize::new(0)),
            rx,
            end,
        },
        tx,
        cancel,
    )
}

#[test]
fn ready_filter_appends_only_the_unchecked_suffix_without_waiting_for_a_busy_worker() {
    let mut state = ReadyTabs::default();
    let (held, tx, cancel) = held_run(50);
    state.run = Some(held);
    let tracks = songs(100);
    let library = Arc::new(LibraryIndex::default());
    let links = BTreeMap::new();
    let ctx = egui::Context::default();
    for _ in 0..5 {
        state.update(&tracks, &links, &library, &ctx);
    }
    assert_eq!(
        state.run.as_ref().unwrap().end,
        50,
        "no parallel worker or blocking join"
    );
    assert!(!cancel.load(Ordering::Relaxed));
    tx.send(vec![ReadySong {
        index: 49,
        path: PathBuf::from("manual.gp5"),
    }])
    .unwrap();
    state.update(&tracks, &links, &library, &ctx);
    assert_eq!(state.checked, 50);
    let suffix = state.run.as_ref().unwrap();
    assert_eq!(suffix.end, 100);
    assert!(
        suffix.progress.load(Ordering::Relaxed) >= 50,
        "the prefix was not recomputed"
    );
    let end = Instant::now() + Duration::from_secs(5);
    while state.still_checking() {
        state.poll();
        assert!(Instant::now() < end);
        std::thread::yield_now();
    }
    assert_eq!(state.checked, 100);
    assert_eq!(state.rows().len(), 1);
    assert_eq!(state.rows()[0].index, 49);
    for _ in 0..5 {
        state.update(&tracks, &links, &library, &ctx);
    }
    assert!(state.run.is_none(), "no matching work on unchanged frames");
}

#[test]
fn ready_filter_cancels_stale_results_on_folder_view_or_account_change() {
    let (held, tx, cancel) = held_run(3);
    let mut state = ReadyTabs {
        enabled: true,
        run: Some(held),
        ..Default::default()
    };
    state.invalidate();
    assert!(cancel.load(Ordering::Relaxed));
    assert!(
        tx.send(Vec::new()).is_err(),
        "a stale reply cannot replace new rows"
    );
    assert!(state.enabled() && state.rows().is_empty());
    let (held, tx, cancel) = held_run(7);
    state.run = Some(held);
    let mut browse = Browse::default();
    browse.ready_tabs = state;
    browse.reset_results();
    assert!(!browse.ready_tabs.enabled());
    assert!(cancel.load(Ordering::Relaxed) && tx.send(Vec::new()).is_err());
    let (held, tx, cancel) = held_run(1);
    browse.ready_tabs.run = Some(held);
    let mut panel = SpotifyPanel::with_client(None);
    panel.browse = browse;
    panel.forget_account();
    assert!(cancel.load(Ordering::Relaxed) && tx.send(Vec::new()).is_err());
}
