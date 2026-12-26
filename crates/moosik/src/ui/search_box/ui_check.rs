//! Offscreen check for the open search box.
use super::*;
use egui_kittest::{Harness, kittest::Queryable};

fn entry(kind: &str, title: &str, by: &str, spotify: bool) -> Entry {
    let id = |kind: &str| {
        if spotify {
            format!("spotify:{kind}:{}", "a".repeat(22))
        } else {
            format!("fixture-{title}")
        }
    };
    match kind {
        "artist" => Entry::Artist(crate::model::ArtistRef {
            id: id("artist"),
            name: title.to_owned(),
            subscribers: None,
            thumbnail: None,
            actions: Default::default(),
        }),
        "album" => Entry::Album(crate::model::AlbumRef {
            id: id("album"),
            title: title.to_owned(),
            artist: by.to_owned(),
            artists: Vec::new(),
            explicit: None,
            year: None,
            kind: None,
            thumbnail: None,
        }),
        _ => {
            let mut track = crate::listening::Metadata {
                id: id("track"),
                title: title.to_owned(),
                ..Default::default()
            }
            .to_track();
            track.artists = vec![crate::model::ArtistLink::plain(by)];
            Entry::Song(track)
        }
    }
}

fn recents() -> Vec<Row> {
    let words = |i, text: &str| Row {
        source: Some("YouTube Music"),
        ..Row::words(Pick::Recent(i), Icon::History, text)
    };
    let opened = |i, entry: Entry| Row::entry(Pick::Recent(i), &entry);
    vec![
        opened(0, entry("album", "Northbound", "Studio Ensemble", true)),
        opened(1, entry("artist", "Night Train", "", true)),
        words(2, "studio ensemble live"),
        opened(3, entry("song", "Interlude", "Studio Ensemble", false)),
        words(
            4,
            "songs for a very long drive through the night with nobody on the road",
        ),
        words(5, "northbound"),
        words(6, "opening"),
        words(7, "one more to scroll to"),
    ]
}

fn typing(matches: bool) -> Vec<Row> {
    let words = |text: &str| Row::words(Pick::Suggestion, Icon::Search, text);
    let mut rows = vec![
        words("northbound"),
        words("northbound studio ensemble"),
        words("north star"),
    ];
    if matches {
        rows.push(Row {
            heading: Some("In your library"),
            ..Row::entry(
                Pick::Match(0),
                &entry("song", "Northbound", "Studio Ensemble", true),
            )
        });
        rows.push(Row::entry(
            Pick::Match(1),
            &entry("album", "Northern Lights", "Night Train", false),
        ));
    }
    rows
}

#[test]
#[ignore = "run scripts/ui-check search to capture rendered artifacts"]
fn search() {
    let dir = std::path::PathBuf::from(
        std::env::var_os("MOOSIK_UI_CHECK_DIR").expect("output directory"),
    );
    let afterglow =
        theme::custom::parse("Afterglow", include_str!("../../../themes/Afterglow.css"))
            .unwrap()
            .palette();
    for (size, width, palette) in [
        ("normal", 900.0, Palette::dark()),
        ("narrow", 490.0, Palette::dark()),
        ("search-wide", 720.0, afterglow),
        ("search-narrow", 390.0, afterglow),
        ("search-tight", 320.0, afterglow),
    ] {
        for (name, query, rows, both) in [
            ("closed", "", vec![], true),
            ("recent", "", recents(), true),
            ("one-account", "", recents(), false),
            ("typing", "north", typing(true), true),
            ("words", "north", typing(false), false),
        ] {
            let mut frames = 0;
            let (mut cursor, mut dismissed) = (None, false);
            let mut query = query.to_owned();
            let mut h = Harness::builder().with_size([width, 480.0]).build_ui_state(
                |ui, last: &mut BoxOutcome| {
                    frames += 1;
                    if frames == 1 {
                        theme::install(ui.ctx());
                        theme::apply(ui.ctx(), &palette);
                        widgets::set_streaming_source_badges(ui.ctx(), both, both);
                        return; // Named fonts take effect on the next frame.
                    }
                    if frames == 2 && !rows.is_empty() {
                        ui.memory_mut(|m| m.request_focus(search_id()));
                    }
                    ui.painter()
                        .rect_filled(ui.ctx().content_rect(), 0.0, palette.window);
                    if let Some(glow) = palette.glow {
                        crate::chrome::glass::paint_glow(ui, &palette, glow, None, false);
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_space(72.0);
                        let input_width = if size == "search-tight" { 96.0 } else { 280.0 };
                        let (pill, _) =
                            ui.allocate_exact_size(vec2(input_width, HEIGHT), Sense::hover());
                        let mut state = BoxState {
                            query: &mut query,
                            rows: &rows,
                            cursor: &mut cursor,
                            dismissed: &mut dismissed,
                            art: &mut |_, _| None,
                            fade: 24.0,
                        };
                        *last = search_box(ui, &palette, pill, &mut state);
                    });
                },
                BoxOutcome::default(),
            );
            for _ in 0..4 {
                h.step();
            }
            assert_eq!(h.state().rows.len(), rows.len(), "{size} {name}");
            if !rows.is_empty() {
                let panel = h.state().panel.unwrap();
                assert!(panel.left() >= 0.0 && panel.right() <= width && panel.bottom() <= 480.0);
                if size == "search-tight" {
                    assert!(panel.width() > 280.0 && panel.top() < HEIGHT);
                }
                h.get_by_label(&rows[1].title).hover();
            }
            for _ in 0..12 {
                h.step();
            }
            h.render()
                .expect("render offscreen search box")
                .save(dir.join(format!("{size}-{name}.png")))
                .expect("write screenshot");
        }
    }
}
