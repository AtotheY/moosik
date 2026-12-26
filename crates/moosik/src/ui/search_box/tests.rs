use super::*;
use crate::search_history::{Kind, SearchHistory};
use egui::{Event, Key, Modifiers, PointerButton, Pos2};

#[test]
fn the_first_down_reaches_the_first_row() {
    assert_eq!(step_cursor(None, true, 3), Some(0));
    assert_eq!(step_cursor(Some(0), true, 3), Some(1));
    assert_eq!(step_cursor(Some(2), true, 3), Some(2), "the end holds");
}

#[test]
fn up_goes_back_and_can_clear_the_highlight() {
    assert_eq!(
        step_cursor(None, false, 3),
        Some(2),
        "from nothing, the last"
    );
    assert_eq!(step_cursor(Some(1), false, 3), Some(0));
    assert_eq!(step_cursor(Some(0), false, 3), None);
}

#[test]
fn an_empty_list_has_nothing_to_highlight() {
    assert_eq!(step_cursor(None, true, 0), None);
    assert_eq!(step_cursor(None, false, 0), None);
}

#[test]
fn only_a_suggestion_that_starts_with_what_was_typed_is_split() {
    assert_eq!(typed_part("radiohead", "Radioh"), 6);
    assert_eq!(typed_part("BEYONCÉ halo", "beyoncé"), "BEYONCÉ".len());
    assert_eq!(typed_part("radiohead", "head"), 0);
    assert_eq!(typed_part("rad", "radiohead"), 0);
    assert_eq!(typed_part("radiohead", ""), 0);
}

#[test]
fn suggestions_for_older_text_only_stay_while_they_still_fit() {
    let suggestions = ["radiohead", "radio", "creep radiohead"].map(str::to_owned);
    let shown = |typed| -> Vec<_> { fitting(&suggestions, "rad", typed).collect() };
    assert_eq!(shown("rad").len(), 3);
    assert_eq!(shown("radioh"), ["radiohead"]);
    assert!(shown("madonna").is_empty());
}

/// The search box alone in a headless `Context`, with the state `App` would lend it. What it
/// asks for is applied the way `search_field` does, and noted.
struct Harness {
    ctx: egui::Context,
    palette: Palette,
    screen: egui::Vec2,
    t: f64,
    query: String,
    suggestions: Vec<String>,
    matches: Vec<Entry>,
    history: SearchHistory,
    cursor: Option<usize>,
    dismissed: bool,
    submitted: Vec<String>,
    opened: Vec<String>,
    played: Vec<String>,
    clears: usize,
    last: BoxOutcome,
}

fn album(id: &str) -> Entry {
    Entry::Album(crate::model::AlbumRef {
        id: id.to_owned(),
        title: format!("Album {id}"),
        artist: "Someone".to_owned(),
        artists: Vec::new(),
        explicit: None,
        year: None,
        kind: None,
        thumbnail: None,
    })
}

impl Harness {
    fn new(words: &[&str]) -> Self {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut history = SearchHistory::default();
        for q in words.iter().rev() {
            history.record(q);
        }
        Self {
            ctx,
            palette: Palette::dark(),
            screen: vec2(900.0, 700.0),
            t: 0.0,
            query: String::new(),
            suggestions: Vec::new(),
            matches: Vec::new(),
            history,
            cursor: None,
            dismissed: false,
            submitted: Vec::new(),
            opened: Vec::new(),
            played: Vec::new(),
            clears: 0,
            last: BoxOutcome::default(),
        }
    }

    fn rows(&self) -> Vec<Row> {
        if !self.query.trim().is_empty() {
            let words = |text: &String| Row::words(Pick::Suggestion, Icon::Search, text);
            let matches = self.matches.iter().enumerate();
            return self
                .suggestions
                .iter()
                .map(words)
                .chain(matches.map(|(i, entry)| Row::entry(Pick::Match(i), entry)))
                .collect();
        }
        let recents = self.history.recents.iter().enumerate();
        recents
            .map(|(i, recent)| match &recent.what {
                What::Words(words) => Row::words(Pick::Recent(i), Icon::History, words),
                What::Opened(opened) => Row::entry(Pick::Recent(i), &opened.entry()),
            })
            .collect()
    }

    fn title(&self, pick: Pick) -> String {
        match pick {
            Pick::Recent(i) => match &self.history.recents[i].what {
                What::Words(words) => words.clone(),
                What::Opened(opened) => opened.id.clone(),
            },
            Pick::Match(i) => self.matches[i].title().to_owned(),
            Pick::Suggestion => unreachable!("a suggestion is searched, not opened"),
        }
    }

    fn pass(&mut self, events: Vec<Event>) -> &BoxOutcome {
        self.t += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        let mut out = BoxOutcome::default();
        let p = self.palette;
        let rows = self.rows();
        let mut state = BoxState {
            query: &mut self.query,
            rows: &rows,
            cursor: &mut self.cursor,
            dismissed: &mut self.dismissed,
            art: &mut |_, _| None,
            fade: 0.0,
        };
        self.ctx
            .run_ui(input, |ui| {
                let (pill, _) = ui.allocate_exact_size(vec2(360.0, HEIGHT), Sense::hover());
                out = search_box(ui, &p, pill, &mut state);
            })
            .drop_without_applying_deltas();
        if let Some(pick) = out.open {
            self.opened.push(self.title(pick));
        }
        if let Some(pick) = out.play {
            self.played.push(self.title(pick));
        }
        if let Some(index) = out.remove {
            self.history.remove(index);
        }
        if out.clear_recents {
            self.clears += 1;
            self.history.clear();
        }
        if out.submit && !self.query.trim().is_empty() {
            self.history.record(&self.query);
            self.submitted.push(self.query.clone());
        }
        self.last = out;
        &self.last
    }

    /// Focus the box and let the panel settle: an area's first frame only measures it.
    fn focus(&mut self) {
        self.ctx.memory_mut(|m| m.request_focus(search_id()));
        for _ in 0..3 {
            self.pass(vec![]);
        }
    }

    fn point(&mut self, at: Pos2) {
        self.pass(vec![Event::PointerMoved(at)]);
        self.pass(vec![]);
    }

    fn click(&mut self, at: Pos2) {
        self.point(at);
        for pressed in [true, false] {
            self.pass(vec![Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.pass(vec![]);
    }

    fn key(&mut self, key: Key) {
        self.pass(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        self.pass(vec![]);
    }

    fn shown(&self) -> usize {
        self.last.rows.len()
    }

    fn words(&self) -> Vec<String> {
        (0..self.history.recents.len())
            .map(|i| self.title(Pick::Recent(i)))
            .collect()
    }
}

#[test]
fn pasting_a_video_link_submits_it_while_plain_text_waits_for_enter() {
    for (text, submit) in [
        ("https://youtu.be/dQw4w9WgXcQ?t=30", true),
        ("never gonna give you up", false),
        ("https://example.com/watch?v=dQw4w9WgXcQ", false),
    ] {
        let mut h = Harness::new(&["previous search"]);
        h.focus();
        h.pass(vec![Event::Paste(text.to_owned())]);
        assert_eq!(h.last.submit, submit, "{text}");
        assert_eq!(h.query, text);
    }
}

#[test]
fn the_recent_list_opens_on_an_empty_focused_box() {
    let mut h = Harness::new(&["mary j blige", "travis scott"]);
    h.pass(vec![]);
    assert_eq!(h.shown(), 0, "the list showed before the box was focused");
    h.focus();
    assert_eq!(h.shown(), 2, "the recent list did not open on focus");
    assert!(h.last.footer.is_some(), "no way to clear");
    let mut empty = Harness::new(&[]);
    empty.focus();
    assert_eq!(empty.shown(), 0, "a panel opened with nothing in it");
}

#[test]
fn the_text_stays_where_it_is_when_the_panel_opens() {
    let at = |h: &Harness| {
        let response = h.ctx.read_response(search_id()).unwrap();
        response.rect.left_center()
    };
    let mut h = Harness::new(&["a"]);
    h.pass(vec![]);
    let closed = at(&h);
    h.focus();
    assert!(h.last.panel.is_some());
    assert!((at(&h) - closed).length() < 0.5, "{closed:?} {:?}", at(&h));
}

#[test]
fn glass_search_keeps_the_input_above_the_menu() {
    let mut h = Harness::new(&["a", "b"]);
    h.palette = theme::custom::parse("Afterglow", include_str!("../../../themes/Afterglow.css"))
        .unwrap()
        .palette();
    h.screen = vec2(400.0, 300.0);
    h.pass(vec![]);
    let input = h.ctx.read_response(search_id()).unwrap().rect;
    h.focus();
    assert_eq!(h.ctx.read_response(search_id()).unwrap().rect, input);
    let panel = h.last.panel.unwrap();
    assert!(panel.top() > input.bottom());
    assert!(panel.bottom() <= h.screen.y && panel.right() <= h.screen.x);
    h.click(h.last.rows[0].center());
    assert_eq!(h.submitted, ["a"]);
    assert_eq!(h.shown(), 0);
}

#[test]
fn the_panel_stays_inside_a_narrow_window() {
    let mut h = Harness::new(&["a", "b"]);
    h.screen = vec2(400.0, 300.0);
    h.focus();
    let panel = h.last.panel.unwrap();
    assert!(panel.left() >= 0.0 && panel.right() <= 400.0, "{panel:?}");
    assert!(panel.bottom() <= 300.0, "{panel:?}");
}

#[test]
fn clicking_a_recent_search_runs_it_and_moves_it_to_the_top() {
    let mut h = Harness::new(&["mary j blige", "travis scott"]);
    h.focus();
    h.click(h.last.rows[1].left_center() + vec2(80.0, 0.0));
    assert_eq!(h.submitted, ["travis scott"]);
    assert_eq!(h.query, "travis scott");
    assert_eq!(h.words(), ["travis scott", "mary j blige"]);
    assert_eq!(h.shown(), 0, "the panel stayed open over the results");
}

#[test]
fn opened_music_opens_or_plays_without_searching() {
    let mut h = Harness::new(&["words"]);
    let opened = crate::search_history::Opened::from_entry(&album("one")).unwrap();
    assert_eq!(opened.kind, Kind::Album);
    h.history.record_opened(opened);
    h.focus();
    assert_eq!(h.last.plays.len(), 1, "words grew a play button");
    h.click(h.last.rows[0].left_center() + vec2(80.0, 0.0));
    assert_eq!(h.opened, ["one"]);
    assert!(h.submitted.is_empty() && h.played.is_empty());
    assert_eq!(h.shown(), 0, "the panel stayed open over the page");

    h.focus();
    h.dismissed = false;
    h.focus();
    h.click(h.last.plays[0].center());
    assert_eq!(h.played, ["one"]);
    assert_eq!(h.opened, ["one"], "playing also opened the page");
}

#[test]
fn the_x_removes_one_without_searching_and_the_list_stays_open() {
    let mut h = Harness::new(&["a", "b", "c"]);
    h.focus();
    h.click(h.last.removes[1].center());
    assert_eq!(h.words(), ["a", "c"]);
    assert!(h.submitted.is_empty(), "removing also ran the search");
    assert_eq!(h.shown(), 2, "the list closed after a removal");
}

#[test]
fn clear_asks_once_without_searching() {
    let mut h = Harness::new(&["a", "b"]);
    h.focus();
    h.click(h.last.footer.unwrap().left_center() + vec2(40.0, 0.0));
    assert_eq!(h.clears, 1);
    assert!(h.submitted.is_empty());
    assert_eq!(h.shown(), 0);
    h.history.record("kept until the dialog is answered");
    h.pass(vec![]);
    assert_eq!(h.shown(), 0, "the panel stayed open over the dialog");
}

#[test]
fn down_and_enter_pick_the_newest_and_escape_hides_the_list() {
    let mut h = Harness::new(&["newest", "older"]);
    h.focus();
    h.key(Key::ArrowDown);
    h.key(Key::Enter);
    assert_eq!(h.submitted, ["newest"]);

    let mut h = Harness::new(&["newest", "older"]);
    h.focus();
    h.key(Key::Escape);
    assert_eq!(h.shown(), 0, "Escape did not hide the list");
    assert!(h.submitted.is_empty());
    h.pass(vec![Event::Text("x".into())]);
    assert!(!h.dismissed);
}

#[test]
fn enter_right_behind_the_text_still_searches() {
    let mut h = Harness::new(&["travis scott"]);
    h.focus();
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    h.pass(vec![Event::Text("madonna".into()), enter]);
    assert_eq!(h.submitted, ["madonna"]);
}

#[test]
fn a_press_does_not_move_to_another_row_when_the_list_changes() {
    let mut h = Harness::new(&["a", "b"]);
    h.focus();
    let at = h.last.removes[1].center();
    h.point(at);
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    h.pass(vec![button(true)]);
    h.history.record("new");
    h.pass(vec![]);
    h.pass(vec![button(false)]);
    h.pass(vec![]);
    assert_eq!(h.words(), ["new", "a", "b"], "the wrong search was removed");
}

#[test]
fn enter_on_a_blank_box_searches_nothing() {
    let mut h = Harness::new(&["travis scott"]);
    h.focus();
    h.key(Key::Enter);
    assert!(h.submitted.is_empty(), "blank Enter ran {:?}", h.submitted);
    let mut h = Harness::new(&[]);
    h.focus();
    h.query = "   ".into();
    h.key(Key::Enter);
    assert!(h.submitted.is_empty());
}

#[test]
fn typing_swaps_recent_searches_for_suggestions_and_matches() {
    let mut h = Harness::new(&["travis scott"]);
    h.focus();
    h.pass(vec![Event::Text("ma".into())]);
    h.suggestions = vec!["mary j blige".into(), "madonna".into()];
    h.matches = vec![album("match")];
    h.pass(vec![]);
    h.pass(vec![]);
    assert_eq!(h.shown(), 3);
    assert!(h.last.removes.is_empty(), "a suggestion can be removed");
    for _ in 0..3 {
        h.key(Key::ArrowDown);
    }
    h.key(Key::Enter);
    assert_eq!(h.opened, ["Album match"]);

    h.focus();
    h.pass(vec![Event::Text("d".into())]);
    h.pass(vec![]);
    h.click(h.last.footer.unwrap().center());
    assert_eq!(h.submitted, ["mad"], "the footer did not search the text");
}

#[test]
fn the_cross_in_the_field_empties_it_and_brings_back_recent_searches() {
    let mut h = Harness::new(&["travis scott"]);
    h.focus();
    h.pass(vec![Event::Text("ma".into())]);
    h.suggestions = vec!["madonna".into()];
    h.pass(vec![]);
    h.pass(vec![]);
    let panel = h.last.panel.unwrap();
    h.click(panel.right_top() + vec2(-18.0, HEIGHT / 2.0));
    assert_eq!(h.query, "");
    assert_eq!(h.last.removes.len(), 1, "recent searches did not come back");
}

#[test]
fn a_long_list_ends_on_a_whole_row_and_follows_the_arrows() {
    let names: Vec<String> = (0..15).map(|i| format!("search {i}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut h = Harness::new(&names);
    h.focus();
    assert_eq!(h.shown(), 15);
    let view = h.last.list.unwrap();
    let last = h.last.rows[RECENTS_IN_VIEW as usize - 1];
    assert!(last.bottom() <= view.bottom() + 0.5, "a row is cut off");
    for _ in 0..10 {
        h.key(Key::ArrowDown);
    }
    h.pass(vec![]);
    let tenth = h.last.rows[9];
    assert!(tenth.top() >= view.top() - 0.5 && tenth.bottom() <= view.bottom() + 0.5);
    h.click(tenth.left_center() + vec2(80.0, 0.0));
    assert_eq!(h.submitted, ["search 9"]);
}

/// Where the field's caret is and what it has selected, as character indices.
fn caret(h: &Harness) -> (usize, usize) {
    let range = egui::TextEdit::load_state(&h.ctx, search_id())
        .and_then(|s| s.cursor.char_range())
        .expect("the field has a caret");
    (range.primary.index.into(), range.secondary.index.into())
}

#[test]
fn a_picked_suggestion_leaves_the_caret_at_its_end_with_nothing_selected() {
    for select_all in [false, true] {
        let mut h = Harness::new(&[]);
        h.focus();
        h.pass(vec![Event::Text("lil".into())]);
        if select_all {
            h.pass(vec![Event::Key {
                key: Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }]);
            assert_eq!(caret(&h), (3, 0), "Ctrl+A did not select the text");
        }
        h.suggestions = vec!["lil baby".into(), "lil uzi vert".into()];
        h.pass(vec![]);
        h.pass(vec![]);
        h.key(Key::ArrowDown);
        h.key(Key::ArrowDown);
        h.key(Key::Enter);
        assert_eq!(h.submitted, ["lil uzi vert"]);
        assert_eq!(caret(&h), (12, 12), "select_all = {select_all}");
    }
}
