//! The queue as returned by Spotify, not a local prediction of playback.
//! A repeated URI is a separate slot. No queue mutation or transport control
//! is involved in inspecting the order or opening a local tab.

use super::*;
use crate::spotify::types::Queue;

pub(super) fn entries(queue: Queue, context: Option<String>) -> Vec<Entry> {
    queue
        .positioned_tracks()
        .map(|(slot, track)| Entry {
            track,
            // The playback context belongs to the current song. Spotify does not
            // provide the origin of each upcoming entry (e.g. a manual addition).
            context: if slot == 0 { context.clone() } else { None },
            queue_slot: Some(slot),
        })
        .collect()
}

impl SpotifyPanel {
    pub(super) fn ordered_queue_ui(
        &mut self,
        ui: &mut Ui,
        settings: &AppSettings,
    ) -> Option<SpotifyAction> {
        let (View::Queue, entries) = self.tracks.as_ref()? else {
            return None;
        };
        let upcoming = entries
            .iter()
            .filter(|e| e.queue_slot.is_some_and(|s| s > 0))
            .count();
        ui.weak(trf!(
            "Upcoming songs: {upcoming} · repeats included",
            "Músicas a seguir: {upcoming} · inclui repetições"
        ));
        if upcoming == 0 {
            ui.label(tr(
                "No upcoming songs reported by Spotify.",
                "O Spotify não informou músicas a seguir.",
            ));
        }
        let len = entries.len();
        let narrow = ui.available_width() < 590.0;
        let height = if narrow {
            48.0 + ui.spacing().interact_size.y + ui.spacing().item_spacing.y
        } else {
            48.0
        };
        let mut action = None;
        egui::ScrollArea::vertical()
            .id_salt("spotify_queue_order")
            .auto_shrink([false, false])
            .max_height(ui.available_height().max(120.0))
            .show_rows(ui, height, len, |ui, range| {
                for i in range {
                    let Some(entry) = self
                        .tracks
                        .as_ref()
                        .and_then(|(_, all)| all.get(i))
                        .cloned()
                    else {
                        continue;
                    };
                    let Some(slot) = entry.queue_slot else {
                        continue;
                    };
                    let track = entry.track;
                    let name = if track.name.is_empty() {
                        tr("Untitled", "Sem título")
                    } else {
                        &track.name
                    };
                    let title = if slot == 0 {
                        trf!("Current · {name}", "Atual · {name}")
                    } else {
                        format!("#{slot} · {name}")
                    };
                    let detail = format!(
                        "{} · {}",
                        track.artists_label(),
                        format_ms(track.duration_ms)
                    );
                    ui.push_id(slot, |ui| {
                        ui.set_min_height(height);
                        browse::catalog_row(
                            ui,
                            narrow,
                            &title,
                            &detail,
                            pick_image(&track.album.images, 48),
                            |ui| {
                                let path = self.tab_for(&track, settings).map(|(p, _)| p);
                                if let Some(open) = self.local_tab_button(ui, &track, path) {
                                    action = Some(open);
                                }
                                self.track_spotify_link(ui, &track);
                            },
                        );
                    });
                }
            });
        action
    }
}
