//! Opening RSE gear, not a playback automation timeline. Only the track and sound
//! subtrees below are read; master effects, instruments and soundbanks aren't pedals.

use serde::Deserialize;

#[derive(Debug, Default)]
pub(super) struct OpeningSound {
    pub label: String,
    pub program: Option<u8>,
    pub effects: Vec<Gear>,
    /// An explicit opening reference that did not resolve on this track.
    pub missing_sound: Option<String>,
}

#[derive(Debug)]
pub(super) struct Gear {
    pub id: String,
    pub parameters: String,
    pub bypassed: bool,
}

/// One entry per `Tracks/Track`, in document order (not track-ID order).
/// `ForcedSound` is deliberately not interpreted: the observed nonpositive values
/// do not establish an index convention. Without an opening event, use the first sound.
pub(super) fn opening_sounds(xml: &str) -> Result<Vec<OpeningSound>, quick_xml::DeError> {
    let gpif: Gpif = quick_xml::de::from_str(xml)?;
    Ok(gpif.tracks.track.into_iter().map(Track::opening).collect())
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Gpif {
    tracks: Tracks,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Tracks {
    track: Vec<Track>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Track {
    sounds: Sounds,
    automations: Automations,
    general_midi: Midi,
    #[serde(rename = "RSE")]
    rse: TrackRse,
}

impl Track {
    fn opening(self) -> OpeningSound {
        let mut sounds = self.sounds.sound.into_iter();
        if let Some(event) = self
            .automations
            .automation
            .iter()
            .find(|a| a.is_opening_sound())
        {
            let reference = event.value.text.trim();
            return match sounds.find(|s| s.matches(reference)) {
                Some(sound) => sound.opening(),
                None => OpeningSound {
                    missing_sound: Some(display_text(reference)),
                    ..OpeningSound::default()
                },
            };
        }
        if let Some(sound) = sounds.next() {
            return sound.opening();
        }

        // GP6: variations and parallel rails are alternatives, not consecutive slots.
        let chain = self
            .rse
            .effect_chains
            .effect_chain
            .into_iter()
            .next()
            .unwrap_or_default();
        let first = chain
            .rail
            .iter()
            .position(|rail| rail.name == "FirstRail")
            .unwrap_or(0);
        OpeningSound {
            label: display_text(&chain.name),
            program: self.general_midi.number(),
            effects: chain
                .rail
                .into_iter()
                .nth(first)
                .map(Slots::gear)
                .unwrap_or_default(),
            missing_sound: None,
        }
    }
}

// Bound display strings only, never the fields used to resolve a reference or map a pedal.
fn display_text(value: &str) -> String {
    value.trim().chars().take(256).collect()
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Midi {
    program: String,
}

impl Midi {
    fn number(&self) -> Option<u8> {
        self.program.trim().parse::<u8>().ok().filter(|&n| n < 128)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Automations {
    automation: Vec<Automation>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Automation {
    #[serde(rename = "Type")]
    kind: String,
    bar: String,
    position: String,
    value: AutomationValue,
}

impl Automation {
    fn is_opening_sound(&self) -> bool {
        self.kind.trim() == "Sound"
            && self.bar.trim().parse::<u32>() == Ok(0)
            && self.position.trim().parse::<f64>() == Ok(0.0)
    }
}

#[derive(Default, Deserialize)]
struct AutomationValue {
    // Other types of automation may have structured values, which are irrelevant here.
    #[serde(default, rename = "$text")]
    text: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Sounds {
    sound: Vec<Sound>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Sound {
    path: String,
    name: String,
    role: String,
    label: String,
    #[serde(rename = "MIDI")]
    midi: Midi,
    #[serde(rename = "RSE")]
    rse: SoundRse,
}

impl Sound {
    fn matches(&self, reference: &str) -> bool {
        // Name alone is not a key: factory and user sounds can share it. Label is display only.
        reference.split(';').map(str::trim).eq([
            self.path.trim(),
            self.name.trim(),
            self.role.trim(),
        ])
    }

    fn opening(self) -> OpeningSound {
        let label = if self.label.trim().is_empty() {
            &self.name
        } else {
            &self.label
        };
        OpeningSound {
            label: display_text(label),
            program: self.midi.number(),
            effects: self.rse.effect_chain.gear(),
            missing_sound: None,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct SoundRse {
    effect_chain: Slots,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct TrackRse {
    effect_chains: Variations,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Variations {
    effect_chain: Vec<Variation>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Variation {
    name: String,
    rail: Vec<Slots>,
}

/// A GP6 Rail or a GP7 sound's EffectChain. Both contain direct Effect children.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Slots {
    #[serde(rename = "@name")]
    name: String,
    effect: Vec<Effect>,
}

impl Slots {
    fn gear(self) -> Vec<Gear> {
        self.effect.into_iter().filter_map(Effect::gear).collect()
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Effect {
    #[serde(rename = "@id")]
    id: String,
    name: String,
    parameters: String,
    #[serde(rename = "ByPass", alias = "Bypass")]
    bypass: Option<()>,
}

impl Effect {
    fn gear(self) -> Option<Gear> {
        let id = self.id.trim();
        let name = self.name.trim();
        // Some writers put a numeric slot ID on the effect and the actual alias in Name.
        let id = if !name.is_empty() && (id.is_empty() || id.parse::<i64>().is_ok()) {
            name
        } else {
            id
        };
        (!id.is_empty()).then(|| Gear {
            id: id.to_owned(),
            parameters: self.parameters.trim().to_owned(),
            bypassed: self.bypass.is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(tracks: &str, master: &str) -> Vec<OpeningSound> {
        opening_sounds(&format!(
            "<GPIF><MasterTrack>{master}</MasterTrack><Tracks>{tracks}</Tracks></GPIF>"
        ))
        .unwrap()
    }

    fn event(kind: &str, bar: &str, pos: &str, value: &str) -> String {
        format!(
            "<Automation><Type>{kind}</Type><Bar>{bar}</Bar><Position>{pos}</Position><Value>{value}</Value></Automation>"
        )
    }

    fn sound(path: &str, role: &str, label: &str, program: &str, slots: &str) -> String {
        format!(
            r#"<Sound><Name>Twin</Name><Label>{label}</Label><Path>{path}</Path><Role>{role}</Role>
            <MIDI><Program>{program}</Program></MIDI><RSE><SoundbankPatch>Not a pedal</SoundbankPatch>
            <EffectChain>{slots}</EffectChain></RSE></Sound>"#
        )
    }

    #[test]
    fn gp6_uses_one_variation_and_one_rail_in_slot_order() {
        let tracks = r#"<Track id="8"/><Track id="4"><Instrument ref="not-gear"/>
            <GeneralMidi><Program>30</Program></GeneralMidi><RSE><Bank>not-gear</Bank>
            <EffectChains><EffectChain><Name>Opening</Name>
            <Rail name="SecondRail"><Effect id="parallel"/></Rail>
            <Rail name="FirstRail"><Effect/><Effect id="X_Unknown"><Name>Not its id</Name>
            <Parameters> 0.25   0.5
1 </Parameters><ByPass/></Effect><Effect id="12"><Name>Alias</Name></Effect>
            <Effect id="13"/><Effect><Name>Named slot</Name></Effect><Effect><Name/></Effect></Rail>
            </EffectChain><EffectChain><Rail><Effect id="later"/></Rail></EffectChain>
            </EffectChains></RSE></Track><Track id="1"><GeneralMidi><Program>0</Program></GeneralMidi></Track>"#;
        let all = score(
            tracks,
            "<Tracks>1 4 8</Tracks><RSE><Effect id='master'/></RSE>",
        );
        assert_eq!(all.len(), 3);
        assert!(all[0].effects.is_empty() && all[0].program.is_none());
        assert_eq!(all[1].label, "Opening");
        assert_eq!(all[1].program, Some(30));
        let fx = &all[1].effects;
        assert_eq!(
            fx.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            ["X_Unknown", "Alias", "13", "Named slot"]
        );
        assert_eq!(fx[0].parameters, "0.25   0.5\n1");
        assert!(fx[0].bypassed && !fx[1].bypassed);
        assert_eq!(all[2].program, Some(0));
    }

    #[test]
    fn gp6_without_named_rail_keeps_the_first_even_when_empty() {
        let tracks = r#"<Track><RSE><EffectChains><EffectChain><Name>Dry</Name>
            <Rail><Effect/></Rail><Rail><Effect id="parallel"/></Rail></EffectChain>
            <EffectChain><Rail><Effect id="later"/></Rail></EffectChain></EffectChains></RSE></Track>"#;
        let all = score(tracks, "");
        assert_eq!(all[0].label, "Dry");
        assert!(all[0].effects.is_empty());
    }

    #[test]
    fn gp7_opening_event_matches_path_name_and_role_not_display_label() {
        let a = sound(
            "P1",
            "User",
            "Same display",
            "26",
            "<Effect id='wrong-path'/>",
        );
        let b = sound(
            "P2",
            "Factory",
            "Same display",
            "27",
            "<Effect id='wrong-role'/>",
        );
        let c = sound(
            "P2",
            "User",
            "Right &amp; dry",
            "31",
            "<Effect/><Effect id='New_Model'><Bypass/><Parameters>1 0</Parameters></Effect>",
        );
        let later = event("Sound", "0", "0.25", "P1;Twin;User");
        let start = event("Sound", "0", "0.000", "P2;Twin;User");
        let unrelated = event("Other", "0", "0", "<Nested/>");
        let tracks = format!(
            r#"<Track><Sounds>{a}{b}{c}</Sounds><GeneralMidi><Program>12</Program></GeneralMidi>
            <RSE><EffectChains><EffectChain><Rail><Effect id="track"/></Rail></EffectChain></EffectChains></RSE>
            <Automations>{unrelated}{later}{start}</Automations></Track>"#
        );
        let all = score(&tracks, &format!("<Automations>{later}</Automations>"));
        let selected = &all[0];
        assert_eq!(selected.label, "Right & dry");
        assert_eq!(selected.program, Some(31));
        assert!(selected.missing_sound.is_none());
        assert_eq!(selected.effects.len(), 1);
        assert_eq!(selected.effects[0].id, "New_Model");
        assert!(selected.effects[0].bypassed);
        assert_eq!(selected.effects[0].parameters, "1 0");
    }

    #[test]
    fn gp7_default_is_first_even_if_empty_and_only_later_sounds_have_gear() {
        let first = sound("A", "Factory", "", "", "<Effect/>");
        let second = sound("B", "User", "Solo", "30", "<Effect id='solo'/>");
        let start = event("Sound", "0", "0", "B;Twin;User");
        let later = event("Sound", "1", "0", "B;Twin;User");
        let tracks = format!(
            r#"<Track><ForcedSound>-2</ForcedSound><Sounds>{first}{second}</Sounds>
            <RSE><EffectChains><EffectChain><Rail><Effect id="legacy"/></Rail></EffectChain></EffectChains>
            <ChannelStrip><Automations>{start}</Automations></ChannelStrip></RSE>
            <Automations>{later}</Automations></Track>"#
        );
        let all = score(&tracks, &format!("<Automations>{start}</Automations>"));
        assert_eq!(all[0].label, "Twin");
        assert!(
            all[0].program.is_none() && all[0].effects.is_empty() && all[0].missing_sound.is_none()
        );
    }

    #[test]
    fn unresolved_reference_never_uses_a_partial_match_or_another_track() {
        let first = sound("A", "Factory", "First", "27", "<Effect id='default'/>");
        let other = sound("A", "User", "Other track", "30", "<Effect id='other'/>");
        let start = event("Sound", "0", "0", "A;Twin;User");
        let tracks = format!(
            "<Track><Sounds>{first}</Sounds><Automations>{start}</Automations></Track><Track><Sounds>{other}</Sounds></Track>"
        );
        let all = score(&tracks, "");
        assert_eq!(all[0].missing_sound.as_deref(), Some("A;Twin;User"));
        assert!(all[0].label.is_empty() && all[0].program.is_none() && all[0].effects.is_empty());
        assert_eq!(all[1].label, "Other track");
    }

    #[test]
    fn empty_tracks_and_malformed_xml_are_distinct() {
        assert!(opening_sounds("<GPIF><Tracks/></GPIF>").unwrap().is_empty());
        assert!(opening_sounds("<GPIF><Tracks><Track/></GPIF>").is_err());
    }
}
