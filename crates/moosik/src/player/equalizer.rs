use std::fmt::Write;
use std::time::{Duration, Instant};

use libmpv2::Mpv;

use crate::equalizer::{BINS, Boost, Genre, HZ, Sound, match_genre};

const EQ: &str = "moosik-eq";
const METER: &str = "moosik-spectrum";
const FILTERS: [&str; 6] = [
    "bass",
    "equalizer",
    "equalizer",
    "equalizer",
    "equalizer",
    "treble",
];
const UPDATE: Duration = Duration::from_millis(40);
const METER_UPDATE: Duration = Duration::from_millis(50);

fn graph(sound: Sound, rate: u32, normalization_db: f64) -> String {
    let mut graph = format!("volume@trim=volume={:.1}dB", sound.preamp(rate));
    for (i, hz) in HZ.iter().enumerate() {
        if hz * 2 >= rate {
            continue;
        }
        let q = if i == 0 || i == 5 {
            std::f64::consts::FRAC_1_SQRT_2
        } else {
            0.95
        };
        write!(
            graph,
            ",{}@b{i}=f={hz}:t=q:w={q}:g={:.1}",
            FILTERS[i],
            sound.db(i)
        )
        .unwrap();
    }
    if let Some((low, high)) = sound.effect.passband(rate) {
        write!(graph, ",highpass=f={low},lowpass=f={high}").unwrap();
    }
    if sound.boost != Boost::Off {
        let gain = sound.boost.db();
        let ceiling = 10.0_f64.powf(-(1.5 + normalization_db.clamp(0.0, 6.0)) / 20.0);
        graph.push_str(",acompressor=threshold=0.5:ratio=2:attack=18:release=220:knee=2.8:link=maximum:detection=rms");
        write!(graph,",volume={gain}dB,alimiter=limit={ceiling:.7}:attack=8:release=140:level=false:latency=1").unwrap();
    }
    graph
}

fn adjust(mpv: &Mpv, from: Sound, to: Sound, rate: u32) -> anyhow::Result<()> {
    let before = from.preamp(rate);
    let after = to.preamp(rate);
    let trim = || {
        mpv.command(
            "af-command",
            &[EQ, "volume", &format!("{after:.1}dB"), "volume@trim"],
        )
    };
    if after < before {
        trim()?;
    }
    for (i, hz) in HZ.iter().enumerate() {
        if hz * 2 < rate && from.half_db[i] != to.half_db[i] {
            mpv.command(
                "af-command",
                &[
                    EQ,
                    "gain",
                    &to.db(i).to_string(),
                    &format!("{}@b{i}", FILTERS[i]),
                ],
            )?;
        }
    }
    if after > before {
        trim()?;
    }
    Ok(())
}

fn meter_graph(channels: usize, rate: u32) -> String {
    let output = if channels == 1 {
        "mono|c0=c0"
    } else {
        "stereo|c0=c0|c1=c1"
    };
    let frequencies = std::array::from_fn::<_, BINS, _>(|i| {
        let x = i as f64 * 5.0 / (BINS - 1) as f64;
        let j = (x as usize).min(4);
        let a = f64::from(HZ[j]);
        a * (f64::from(HZ[j + 1]) / a).powf(x - j as f64)
    });
    let count = frequencies.partition_point(|hz| hz * 2.0 < f64::from(rate));
    let mut graph = format!("asplit={}[dry]", count + 1);
    for i in 0..count {
        write!(graph, "[b{i}]").unwrap();
    }
    for (i, hz) in frequencies.iter().take(count).enumerate() {
        write!(graph, ";[b{i}]bandpass=f={hz:.1}:t=q:w=3[m{i}]").unwrap();
    }
    graph.push_str(";[dry]");
    for i in 0..count {
        write!(graph, "[m{i}]").unwrap();
    }
    write!(graph, "amerge=inputs={},astats=metadata=1:reset=1:measure_perchannel=RMS_level:measure_overall=none,pan={output}", count+1).unwrap();
    graph
}

fn add(mpv: &Mpv, label: &str, graph: String) -> anyhow::Result<()> {
    mpv.command("af", &["add", &format!("@{label}:lavfi=[{graph}]")])?;
    Ok(())
}

fn remove(mpv: &Mpv, label: &str) {
    if let Err(error) = mpv.command("af", &["remove", &format!("@{label}")]) {
        tracing::warn!(%error, label, "could not remove audio filter");
    }
}

#[derive(Default)]
pub(crate) struct Processing {
    pub saved: Sound,
    pub genre: Option<Genre>,
    embedded: Option<Genre>,
    read_metadata: bool,
    normalization_db: f64,
    applied: Option<Sound>,
    previewed: bool,
    last_update: Option<Instant>,
    rate: Option<u32>,
    channels: Option<usize>,
    last_poll: Option<Instant>,
    misses: u8,
    pub levels: [f32; BINS],
    pub failed: bool,
    pub spectrum_failed: bool,
}

impl Processing {
    pub fn detach(&mut self, mpv: &Mpv) {
        self.stop_meter(mpv);
        if self.applied.is_some() {
            remove(mpv, EQ);
        }
        *self = Self {
            saved: self.saved,
            ..Default::default()
        };
    }

    pub fn start(&mut self, mpv: &Mpv) {
        self.stop_meter(mpv);
        self.genre = None;
        self.embedded = None;
        self.read_metadata = false;
        self.normalization_db = 0.0;
        self.rate = None;
        self.failed = false;
        self.spectrum_failed = false;
        self.commit(mpv, self.saved);
    }

    pub fn rate(&self) -> u32 {
        self.rate.unwrap_or(48000)
    }

    pub fn set_normalization(&mut self, mpv: &Mpv, gain: f64) {
        let reserve = gain.clamp(0.0, 6.0);
        if self.normalization_db != reserve {
            self.normalization_db = reserve;
            if let Some(sound) = self.applied
                && sound.boost != Boost::Off
            {
                self.commit(mpv, sound);
            }
        }
    }

    fn commit(&mut self, mpv: &Mpv, sound: Sound) {
        if self.previewed
            && sound.enabled
            && let Some(from) = self.applied
            && from != sound
            && adjust(mpv, from, sound, self.rate()).is_err()
        {
            remove(mpv, EQ);
            self.applied = None;
        }
        self.previewed = false;
        self.failed = false;
        if !sound.enabled {
            if self.applied.take().is_some() {
                remove(mpv, EQ);
            }
            return;
        }
        if let Err(error) = add(mpv, EQ, graph(sound, self.rate(), self.normalization_db)) {
            tracing::warn!(%error, "equalizer unavailable");
            self.failed = true;
            if self.applied.take().is_some() {
                remove(mpv, EQ);
            }
        } else {
            self.applied = Some(sound);
        }
    }

    pub fn sync(
        &mut self,
        mpv: &Mpv,
        saved: Sound,
        preview: Option<Sound>,
        playing: bool,
        meter: bool,
        genres: Option<&str>,
    ) {
        let previous = self.saved.for_genre(self.genre);
        self.saved = saved;
        let old_rate = self.rate();
        if saved.enabled && self.rate.is_none() && playing {
            self.rate = mpv
                .get_property::<i64>("audio-params/samplerate")
                .ok()
                .filter(|v| (4000..=768000).contains(v))
                .map(|v| v as u32);
        }
        if saved.enabled
            && playing
            && self.rate.is_some()
            && saved.auto_genre
            && !self.read_metadata
        {
            self.embedded = mpv
                .get_property::<String>("metadata/by-key/genre")
                .ok()
                .as_deref()
                .and_then(match_genre);
            self.read_metadata = true;
        }
        self.genre = if saved.enabled && saved.auto_genre && genres != Some("") {
            genres.and_then(match_genre).or(self.embedded)
        } else {
            None
        };
        let current = saved.for_genre(self.genre);
        if current != previous || old_rate != self.rate() || (self.previewed && preview.is_none()) {
            self.commit(mpv, current);
        }
        if let (Some(from), Some(to)) = (self.applied, preview)
            && from != to
            && self.last_update.is_none_or(|t| t.elapsed() >= UPDATE)
        {
            if adjust(mpv, from, to, self.rate()).is_err() {
                remove(mpv, EQ);
                self.applied = None;
                self.commit(mpv, to);
            } else {
                self.applied = Some(to);
            }
            self.previewed = true;
            self.last_update = Some(Instant::now());
        }
        if !meter || !playing || !saved.enabled || self.failed {
            self.stop_meter(mpv);
            self.spectrum_failed = false;
        } else if !self.spectrum_failed && self.rate.is_some() {
            self.poll_meter(mpv);
        }
    }

    pub fn stop_meter(&mut self, mpv: &Mpv) {
        if self.channels.take().is_some() {
            remove(mpv, METER);
            self.levels.fill(0.0);
        }
        self.last_poll = None;
        self.misses = 0;
    }

    fn poll_meter(&mut self, mpv: &Mpv) {
        if self.last_poll.is_some_and(|t| t.elapsed() < METER_UPDATE) {
            return;
        }
        self.last_poll = Some(Instant::now());
        let Some(channels) = self.channels else {
            let Ok(n) = mpv.get_property::<i64>("audio-params/channel-count") else {
                return;
            };
            if !(1..=2).contains(&n)
                || add(mpv, METER, meter_graph(n as usize, self.rate())).is_err()
            {
                self.spectrum_failed = true;
            } else {
                self.channels = Some(n as usize);
            }
            return;
        };
        let data = mpv
            .get_property::<String>("af-metadata/moosik-spectrum")
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
        let mut valid = false;
        for (i, level) in self.levels.iter_mut().enumerate() {
            let mut power = 0.0_f32;
            for channel in 1..=channels {
                let key = format!("lavfi.astats.{}.RMS_level", channels * (i + 1) + channel);
                if let Some(db) = data
                    .as_ref()
                    .and_then(|v| v.get(&key))
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<f32>().ok())
                {
                    valid = true;
                    if db.is_finite() {
                        power += 10.0_f32.powf(db / 10.0);
                    }
                }
            }
            let sample = ((10.0 * (power / channels as f32).log10() + 78.0) / 78.0).clamp(0.0, 1.0);
            *level += (sample - *level) * if sample > *level { 0.82 } else { 0.34 };
        }
        self.misses = if valid { 0 } else { self.misses + 1 };
        if self.misses >= 20 {
            self.stop_meter(mpv);
            self.spectrum_failed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::equalizer::Effect;

    #[test]
    fn low_sample_rates_omit_unavailable_bands() {
        let filters = graph(
            Sound {
                effect: Effect::LoFi,
                ..Default::default()
            },
            8000,
            0.0,
        );
        assert!(!filters.contains("treble"));
        assert!(filters.ends_with("lowpass=f=3999"));
        let meter = meter_graph(1, 8000);
        assert!(!meter.contains("b20") && !meter.contains("3920"));
    }

    fn test_player() -> Mpv {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        super::super::restore_c_locale();
        Mpv::with_initializer(|init| {
            init.set_property("ao", "null")?;
            init.set_property("vid", "no")?;
            init.set_property("terminal", "no")
        })
        .unwrap()
    }

    #[test]
    #[ignore = "requires libmpv with lavfi and astats"]
    fn booster_reserves_normalization_before_the_first_sample() {
        for gain in [0.0_f32, 6.0] {
            let mpv = test_player();
            let filters = super::super::PlaybackFilters::default();
            filters.state().saved = Sound {
                enabled: true,
                boost: Boost::High,
                ..Default::default()
            };
            filters.state().start(&mpv);
            add(
                &mpv,
                "peak",
                "astats=metadata=1:reset=0:measure_perchannel=none:measure_overall=Peak_level"
                    .into(),
            )
            .unwrap();
            filters
                .load(
                    &mpv,
                    "av://lavfi:sine=frequency=1000:sample_rate=48000,volume=15dB",
                    100.0,
                    Some(-gain),
                    true,
                    None,
                )
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                std::thread::sleep(Duration::from_millis(60));
                if let Ok(value) =
                    mpv.get_property::<String>("af-metadata/peak/lavfi.astats.Overall.Peak_level")
                    && let Ok(peak) = value.parse::<f32>()
                    && peak.is_finite()
                {
                    assert!(
                        (peak + gain + 1.5).abs() < 0.05,
                        "peak {peak} with {gain} dB normalization"
                    );
                    break;
                }
                assert!(Instant::now() < deadline, "missing peak levels");
            }
        }
    }

    #[test]
    #[ignore = "requires libmpv with lavfi and astats"]
    fn live_equalizer() {
        let mpv = test_player();
        add(&mpv, "other", "volume=1".into()).unwrap();
        let flat = Sound {
            enabled: true,
            auto_preamp: false,
            ..Default::default()
        };
        let mut eq = Processing {
            saved: flat,
            ..Default::default()
        };
        for (layout, channels) in [("stereo", 2), ("mono", 1)] {
            eq.saved = flat;
            eq.start(&mpv);
            let mut url = "av://lavfi:sine=frequency=1000:sample_rate=48000".to_owned();
            if channels == 2 {
                url.push_str(",pan=stereo|c0=c0|c1=-1*c0");
            }
            super::super::load(&mpv, &url, 70.0, Some(6.0), true, None).unwrap();
            let read = |eq: &mut Processing, sound: Sound, preview: Option<Sound>| {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut samples = 0;
                loop {
                    std::thread::sleep(Duration::from_millis(60));
                    eq.sync(&mpv, sound, preview, true, true, None);
                    assert!(!eq.failed && !eq.spectrum_failed);
                    if let Ok(value) = mpv.get_property::<String>(&format!(
                        "af-metadata/{METER}/lavfi.astats.{}.RMS_level",
                        13 * channels + 1
                    )) && let Ok(db) = value.parse::<f32>()
                        && db.is_finite()
                    {
                        samples += 1;
                        if samples >= 6 {
                            return db;
                        }
                    }
                    assert!(Instant::now() < deadline, "missing meter for {layout}");
                }
            };
            let baseline = read(&mut eq, flat, None);
            assert_eq!(eq.channels, Some(channels));
            assert_eq!(
                eq.levels
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .unwrap()
                    .0,
                12
            );
            let mut boost = flat;
            boost.half_db[3] = 16;
            let boosted = read(&mut eq, flat, Some(boost));
            assert!(
                (boosted - baseline - 8.0).abs() < 0.4,
                "{baseline} -> {boosted}"
            );
            eq.sync(&mpv, flat, None, true, true, None);
            let restored = read(&mut eq, flat, None);
            assert!(
                (restored - baseline).abs() < 0.4,
                "{baseline} -> {restored}"
            );
            let trimmed = read(
                &mut eq,
                Sound {
                    auto_preamp: true,
                    ..boost
                },
                None,
            );
            assert!((trimmed - baseline).abs() < 0.4, "{baseline} -> {trimmed}");
            let filtered = read(
                &mut eq,
                Sound {
                    effect: Effect::Underwater,
                    ..flat
                },
                None,
            );
            assert!(filtered < baseline - 6.0);
            if let Ok(gain) = mpv.get_property::<f64>("volume-gain") {
                assert_eq!(gain, -6.0);
            }
            let boosted = read(
                &mut eq,
                Sound {
                    boost: Boost::High,
                    ..flat
                },
                None,
            );
            assert!(
                (boosted - baseline - 9.0).abs() < 0.4,
                "{baseline} -> {boosted}"
            );
            let auto = Sound {
                auto_genre: true,
                ..flat
            };
            eq.sync(&mpv, auto, None, true, false, Some("Jazz"));
            assert_eq!(
                eq.applied.unwrap().half_db,
                match_genre("Jazz").unwrap().bands
            );
            eq.sync(&mpv, auto, None, true, false, Some("Rock"));
            assert_eq!(
                eq.applied.unwrap().half_db,
                match_genre("Rock").unwrap().bands
            );
            eq.sync(&mpv, auto, None, true, false, None);
            assert_eq!(eq.applied, Some(auto));
            eq.sync(&mpv, flat, None, true, false, None);
            let af = mpv.get_property::<String>("af").unwrap();
            assert!(af.contains(EQ) && !af.contains(METER));
            eq.sync(&mpv, Sound::default(), None, true, false, None);
            let af = mpv.get_property::<String>("af").unwrap();
            assert!(!af.contains(EQ) && !af.contains(METER) && af.contains("other"));
            eq.sync(&mpv, flat, None, true, true, None);
            eq.detach(&mpv);
            assert_eq!(eq.saved, flat);
            assert!(eq.channels.is_none() && eq.applied.is_none() && eq.rate.is_none());
            assert!(!mpv.get_property::<String>("af").unwrap().contains("moosik"));
            mpv.command("stop", &[]).unwrap();
        }
    }
}
