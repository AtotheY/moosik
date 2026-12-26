use serde::{Deserialize, Serialize};

pub(crate) const HZ: [u32; 6] = [60, 150, 400, 1000, 2400, 15000];
pub(crate) const BINS: usize = 21;
pub(crate) const LIMIT: i8 = 18;
pub(crate) type Bands = [i8; 6];

fn read_bands<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Bands, D::Error> {
    Ok(Bands::deserialize(input)?.map(|value| value.clamp(-LIMIT, LIMIT)))
}

pub(crate) const PRESETS: [(&str, Bands); 10] = [
    ("Flat", [0; 6]),
    ("Bass boost", [10, 8, 6, 2, 0, 0]),
    ("Vocal", [-6, -4, 2, 8, 6, 2]),
    ("Bright", [-4, -2, 0, 2, 6, 8]),
    ("Warm", [6, 4, 2, 0, -2, -4]),
    ("Scoop", [10, 8, -9, 2, 0, 0]),
    ("Rock", [5, 3, -2, 1, 4, 2]),
    ("Pop", [3, 1, -1, 3, 4, 1]),
    ("Acoustic", [-1, 1, 2, 3, 2, 1]),
    ("Dance", [6, 4, -3, 0, 2, 3]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Genre {
    pub label: &'static str,
    pub bands: Bands,
}

pub(crate) fn match_genre(tags: &str) -> Option<Genre> {
    tags.split([',', ';', '/', '|']).find_map(|tag| {
        let normalized = tag.trim().to_ascii_lowercase().replace(['-', '_'], " ");
        let (label, index) = match normalized.trim_start_matches("genre:").trim() {
            "hip hop" | "hiphop" | "rap" | "trap" | "drill" => ("Hip-hop", 1),
            "spoken word" | "podcast" | "vocal" | "audiobook" => ("Vocal", 2),
            "jazz" | "blues" | "swing" | "smooth jazz" => ("Jazz", 4),
            "soul" | "r&b" | "rnb" | "rhythm and blues" | "neo soul" => ("Soul", 4),
            "rock" | "alternative" | "alternative rock" | "indie rock" | "classic rock"
            | "punk rock" | "punk" | "hard rock" | "metal" | "heavy metal" | "grunge" => {
                ("Rock", 6)
            }
            "pop" | "indie pop" | "k pop" | "j pop" | "synthpop" | "pop rock" | "latin pop" => {
                ("Pop", 7)
            }
            "classical" | "orchestral" | "symphonic" | "soundtrack" => ("Classical", 8),
            "folk" | "acoustic" | "country" | "singer songwriter" => ("Acoustic", 8),
            "dance" | "edm" | "electronic" | "electronica" | "techno" | "house" | "deep house"
            | "dubstep" | "trance" | "drum and bass" | "dnb" => ("Dance", 9),
            "reggaeton" | "reggae" | "dancehall" | "afrobeats" => ("Dance", 9),
            _ => return None,
        };
        Some(Genre {
            label,
            bands: PRESETS[index].1,
        })
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Boost {
    #[default]
    Off,
    Low,
    Medium,
    High,
}

impl Boost {
    pub const ALL: [Self; 4] = [Self::Off, Self::Low, Self::Medium, Self::High];

    pub fn db(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Low => 3,
            Self::Medium => 6,
            Self::High => 9,
        }
    }

    pub fn label(self) -> &'static str {
        ["Off", "+3 dB", "+6 dB", "+9 dB"][self as usize]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Effect {
    #[default]
    None,
    Underwater,
    Telephone,
    LoFi,
}

impl Effect {
    pub const ALL: [Self; 4] = [Self::None, Self::Underwater, Self::Telephone, Self::LoFi];

    pub fn passband(self, rate: u32) -> Option<(u32, u32)> {
        let (low, high) = match self {
            Self::None => return None,
            Self::Underwater => (12, 590),
            Self::Telephone => (480, 3000),
            Self::LoFi => (130, 4700),
        };
        Some((low, high.min(rate / 2 - 1)))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Underwater => "Underwater",
            Self::Telephone => "Telephone",
            Self::LoFi => "Lo-fi",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Sound {
    pub enabled: bool,
    #[serde(deserialize_with = "read_bands")]
    pub half_db: Bands,
    pub auto_preamp: bool,
    pub effect: Effect,
    pub boost: Boost,
    pub auto_genre: bool,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            enabled: false,
            half_db: [0; 6],
            auto_preamp: true,
            effect: Effect::None,
            boost: Boost::Off,
            auto_genre: false,
        }
    }
}

impl Sound {
    pub fn for_genre(mut self, genre: Option<Genre>) -> Self {
        if self.auto_genre
            && let Some(genre) = genre
        {
            self.half_db = genre.bands;
        }
        self
    }

    pub fn db(&self, band: usize) -> f64 {
        f64::from(self.half_db[band].clamp(-LIMIT, LIMIT)) * 0.5
    }

    pub fn preamp(&self, rate: u32) -> f64 {
        if !self.enabled || !self.auto_preamp || self.half_db.iter().all(|&v| v <= 0) {
            return 0.0;
        }
        let angle = std::f64::consts::PI / f64::from(rate);
        let centres = HZ.map(|hz| (angle * f64::from(hz)).tan());
        let gains = std::array::from_fn::<_, 6, _>(|i| 10f64.powf(self.db(i) / 20.0));
        let passband = self.effect.passband(rate).map(|(low, high)| {
            (
                (angle * f64::from(low)).tan(),
                (angle * f64::from(high)).tan(),
            )
        });
        let mut peak = 1.0_f64;
        for step in 0..=240 {
            let hz = (f64::from(rate) * 0.499).powf(f64::from(step) / 240.0);
            let frequency = (angle * hz).tan();
            let mut power = 1.0;
            if let Some((low, high)) = passband {
                power /= (1.0 + (low / frequency).powi(4)) * (1.0 + (frequency / high).powi(4));
            }
            for (i, &gain) in gains.iter().enumerate() {
                if gain == 1.0 || HZ[i] * 2 >= rate {
                    continue;
                }
                let x = (frequency / centres[i]).powi(2);
                power *= match i {
                    0 => gain * (gain + x * x) / (1.0 + gain * x * x),
                    5 => gain * (1.0 + gain * x * x) / (gain + x * x),
                    _ => {
                        let a = (1.0 - x).powi(2);
                        let b = x / 0.95_f64.powi(2);
                        (a + b * gain) / (a + b / gain)
                    }
                };
            }
            peak = peak.max(power);
        }
        if peak > 1.0 {
            -(100.0 * peak.log10()).ceil() / 10.0
        } else {
            0.0
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Preset {
    pub name: String,
    #[serde(deserialize_with = "read_bands")]
    pub half_db: Bands,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Equalizer {
    pub sound: Sound,
    pub sliders: bool,
    pub spectrum: bool,
    pub presets: Vec<Preset>,
}

impl Default for Equalizer {
    fn default() -> Self {
        Self {
            sound: Sound::default(),
            sliders: false,
            spectrum: true,
            presets: Vec::new(),
        }
    }
}

impl Equalizer {
    pub fn choices(&self) -> impl Iterator<Item = (&str, Bands)> {
        self.presets
            .iter()
            .rev()
            .map(|p| (p.name.as_str(), p.half_db))
            .chain(PRESETS.iter().copied())
    }

    pub fn name(&self) -> &str {
        self.choices()
            .find(|(_, bands)| *bands == self.sound.half_db)
            .map_or("Custom", |(name, _)| name)
    }

    pub fn validate_name(&self, name: &str) -> Result<(), &'static str> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 24 || name.chars().any(char::is_control) {
            return Err("Use 1 to 24 characters.");
        }
        if name.eq_ignore_ascii_case("Custom")
            || self
                .choices()
                .any(|(label, _)| label.eq_ignore_ascii_case(name))
        {
            return Err("That name is already in use.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_old_profiles_start_bypassed() {
        let mut settings: crate::settings::Settings = serde_json::from_str("{}").unwrap();
        assert!(!settings.equalizer.sound.enabled);
        let eq = &mut settings.equalizer;
        eq.sound.enabled = true;
        eq.sound.half_db = [1, -9, 3, 0, 1, 2];
        eq.sound.effect = Effect::LoFi;
        eq.sound.auto_genre = true;
        eq.sound.boost = Boost::Medium;
        eq.presets.push(Preset {
            name: "Desk".into(),
            half_db: eq.sound.half_db,
        });
        assert_eq!(eq.name(), "Desk");
        for invalid in [" ", "desk", " FLAT ", "Custom"] {
            assert!(eq.validate_name(invalid).is_err());
        }
        let json = serde_json::to_string(&settings).unwrap();
        let decoded: crate::settings::Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.equalizer, settings.equalizer);
    }

    #[test]
    fn genre_changes_leave_manual_presets_intact() {
        let manual = Sound {
            auto_genre: true,
            half_db: [3, 4, 0, 1, -1, 0],
            ..Default::default()
        };
        let rock = match_genre("driving, genre:Hard Rock");
        assert_eq!(manual.for_genre(rock).half_db, PRESETS[6].1);
        assert_eq!(
            manual.for_genre(match_genre("hip-hop / rap")).half_db,
            PRESETS[1].1
        );
        assert_eq!(manual.for_genre(match_genre("popcorn")), manual);
        let off = Sound {
            auto_genre: false,
            ..manual
        };
        assert_eq!(off.for_genre(rock), off);
    }

    #[test]
    fn effect_cuts_and_inactive_bands_leave_passband_alone() {
        let mut s = Sound {
            enabled: true,
            half_db: [0, 0, 0, 0, 0, 18],
            ..Default::default()
        };
        assert_eq!(s.preamp(48000), -9.0);
        assert_eq!(s.preamp(22050), 0.0);
        s.effect = Effect::Underwater;
        assert_eq!(s.preamp(48000), 0.0);
        let s: Sound = serde_json::from_str(r#"{"half_db":[-70,22,0,0,0,0]}"#).unwrap();
        assert_eq!(s.half_db, [-LIMIT, LIMIT, 0, 0, 0, 0]);
    }

    #[test]
    fn headroom_accounts_for_overlapping_bands_without_lifting_cuts() {
        let mut s = Sound {
            enabled: true,
            half_db: PRESETS[1].1,
            ..Sound::default()
        };
        assert!(s.preamp(48000) < -5.0);
        s.half_db = [0, 0, 12, 0, 0, 0];
        assert!((s.preamp(44100) + 6.0).abs() < 0.11);
        s.auto_preamp = false;
        assert_eq!(s.preamp(48000), 0.0);
        s.auto_preamp = true;
        s.half_db = [-18; 6];
        assert_eq!(s.preamp(48000), 0.0);
    }
}
