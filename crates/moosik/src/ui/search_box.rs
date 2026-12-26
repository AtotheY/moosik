//! The search box: a pill in the top bar that grows into a panel while it is in use. Empty, it
//! lists recent searches; while typing, suggestions and the library's own matches.

use std::sync::Arc;

use egui::{CornerRadius, Rect, Sense, Ui, vec2};

use crate::app::App;
use crate::icons::Icon;
use crate::model::Entry;
use crate::search_history::What;
use crate::theme::{self, Palette};
use crate::widgets::{self, ArtShape};

pub(crate) const HEIGHT: f32 = 36.0;
/// The open panel, which is wider than the pill it grows from.
const PANEL_W: f32 = 480.0;
const PANEL_MARGIN: f32 = 8.0;
const PANEL_RADIUS: u8 = 18;
const ROW_H: f32 = 48.0;
const WORDS_H: f32 = 34.0;
const HEADING_H: f32 = 28.0;
const FOOTER_H: f32 = 38.0;
const LIST_PAD: f32 = 6.0;
const ART: f32 = 36.0;
/// How many recent searches are in view; the rest scroll.
const RECENTS_IN_VIEW: f32 = 7.0;
/// Suggestions make room for library matches when there are any.
const SUGGESTIONS: usize = 8;
const SUGGESTIONS_ABOVE_MATCHES: usize = 3;

pub(crate) fn search_id() -> egui::Id {
    egui::Id::new("ytm-search-field")
}

fn panel_id() -> egui::Id {
    search_id().with("panel")
}

/// Whether the open list is being used: pointed at, or moved through with the arrows. It must
/// not change under that.
pub(crate) fn in_use(ctx: &egui::Context, cursor: Option<usize>) -> bool {
    let focused = ctx.memory(|m| m.has_focus(search_id()));
    let pointed = ctx
        .pointer_latest_pos()
        .zip(ctx.memory(|m| m.area_rect(panel_id())))
        .is_some_and(|(at, panel)| panel.contains(at));
    focused && (pointed || cursor.is_some())
}

/// What a row stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    /// By its place in the search history.
    Recent(usize),
    Suggestion,
    /// By its place in the library matches.
    Match(usize),
}

pub(crate) enum Lead {
    Icon(Icon),
    Art(Option<Arc<str>>, ArtShape),
}

pub(crate) struct Row {
    pub pick: Pick,
    /// What it stands for rather than where it is, so a press stays with its row when the list
    /// changes under the pointer.
    key: String,
    pub lead: Lead,
    pub title: String,
    pub detail: String,
    pub source: Option<&'static str>,
    /// The heading above this row.
    pub heading: Option<&'static str>,
    /// Choosing it searches its title, rather than opening something.
    pub words: bool,
    pub playable: bool,
}

impl Row {
    fn words(pick: Pick, icon: Icon, title: &str) -> Self {
        Self {
            pick,
            key: title.to_owned(),
            lead: Lead::Icon(icon),
            title: title.to_owned(),
            detail: String::new(),
            source: None,
            heading: None,
            words: true,
            playable: false,
        }
    }

    fn entry(pick: Pick, entry: &Entry) -> Self {
        let by = |kind: &str, by: &str| {
            if by.is_empty() {
                kind.to_owned()
            } else {
                format!("{kind} • {by}")
            }
        };
        let id = match entry {
            Entry::Song(t) | Entry::Video(t) => &t.video_id,
            Entry::Artist(a) => &a.id,
            Entry::Album(a) => &a.id,
            Entry::Playlist(p) => &p.id,
            Entry::Mood(m) => &m.params,
        };
        let square = ArtShape::Square;
        let (art, detail) = match entry {
            Entry::Song(t) => ((&t.thumbnail, square), by("Song", &t.artist_line())),
            Entry::Video(t) => ((&t.thumbnail, square), by("Video", &t.artist_line())),
            Entry::Artist(a) => ((&a.thumbnail, ArtShape::Circle), "Artist".to_owned()),
            Entry::Album(a) => (
                (&a.thumbnail, square),
                by(a.kind.as_deref().unwrap_or("Album"), &a.artist),
            ),
            Entry::Playlist(p) => ((&p.thumbnail, square), by("Playlist", &p.author)),
            Entry::Mood(_) => ((&None, square), String::new()),
        };
        Self {
            pick,
            key: id.clone(),
            lead: Lead::Art(art.0.clone(), art.1),
            title: entry.title().to_owned(),
            detail,
            source: Some(entry.source_name()),
            heading: None,
            words: false,
            playable: !matches!(entry, Entry::Artist(_) | Entry::Mood(_)),
        }
    }

    fn height(&self) -> f32 {
        if matches!(self.pick, Pick::Suggestion) {
            WORDS_H
        } else {
            ROW_H
        }
    }

    fn removable(&self) -> bool {
        matches!(self.pick, Pick::Recent(_))
    }
}

/// What the search box needs from the app, borrowed for one frame.
pub(crate) struct BoxState<'a> {
    pub query: &'a mut String,
    pub rows: &'a [Row],
    /// Where the arrow keys have moved the highlight; see `App::suggestion_cursor`.
    pub cursor: &'a mut Option<usize>,
    /// The panel was put away and stays so until the box is typed in or clicked again.
    pub dismissed: &'a mut bool,
    pub art: &'a mut dyn FnMut(&egui::Context, &Arc<str>) -> Option<egui::TextureHandle>,
    /// See [`widgets::scroll_fade`].
    pub fade: f32,
}

/// What a frame of the search box asks the app to do.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct BoxOutcome {
    /// The text changed: autocomplete is due for a refetch.
    pub typed: bool,
    pub submit: bool,
    pub open: Option<Pick>,
    pub play: Option<Pick>,
    pub remove: Option<usize>,
    pub clear_recents: bool,
    /// Where things were drawn this frame, empty with no panel open. Only the tests read these:
    /// they click what a person would.
    pub rows: Vec<Rect>,
    pub removes: Vec<Rect>,
    pub plays: Vec<Rect>,
    pub footer: Option<Rect>,
    pub list: Option<Rect>,
    pub panel: Option<Rect>,
}

/// Draw the search box in the top bar and act on it.
pub(crate) fn search_field(app: &mut App, ui: &mut Ui, width: f32) {
    let p = app.palette;
    let (pill, _) = ui.allocate_exact_size(vec2(width, HEIGHT), Sense::hover());
    let focused = ui.memory(|m| m.has_focus(search_id()));
    let rows = if focused {
        rows(app)
    } else {
        // What is in the library can change until the box is used again.
        app.library_matches.forget();
        Vec::new()
    };
    let out = {
        let App {
            query,
            suggestion_cursor,
            recent_dismissed,
            images,
            backend,
            settings,
            ..
        } = app;
        let mut art = |ctx: &egui::Context, url: &Arc<str>| {
            super::art_texture(images, &*backend, ctx, Some(url), ART).cloned()
        };
        let mut state = BoxState {
            query,
            rows: &rows,
            cursor: suggestion_cursor,
            dismissed: recent_dismissed,
            art: &mut art,
            fade: widgets::scroll_fade(settings),
        };
        search_box(ui, &p, pill, &mut state)
    };
    if out.typed {
        app.query_changed_at = Some(std::time::Instant::now());
    }
    let entry = |app: &App, pick| match pick {
        Pick::Recent(index) => match &app.search_history.recents.get(index)?.what {
            What::Opened(opened) => Some(opened.entry()),
            What::Words(_) => None,
        },
        Pick::Match(index) => app.library_matches.entries.get(index).cloned(),
        Pick::Suggestion => None,
    };
    if let Some(entry) = out.open.and_then(|pick| entry(app, pick)) {
        app.open_found(entry);
    } else if let Some(entry) = out.play.and_then(|pick| entry(app, pick)) {
        app.play_found(entry);
    }
    if let Some(index) = out.remove {
        app.remove_recent_search(index);
    }
    if out.clear_recents {
        app.ask_to_clear_recent_searches();
    }
    if out.submit {
        app.clear_suggestions();
        app.submit_search();
    }
}

fn rows(app: &mut App) -> Vec<Row> {
    if app.query.trim().is_empty() {
        let history = &app.search_history;
        return history
            .ordered(app.leading_provider())
            .into_iter()
            .map(|index| {
                let recent = &history.recents[index];
                let pick = Pick::Recent(index);
                match &recent.what {
                    What::Words(words) => Row {
                        source: recent.source().map(crate::model::Provider::name),
                        ..Row::words(pick, Icon::History, words)
                    },
                    What::Opened(opened) => Row::entry(pick, &opened.entry()),
                }
            })
            .collect();
    }
    app.find_library_matches();
    let matches = &app.library_matches.entries;
    let suggestions = if matches.is_empty() {
        SUGGESTIONS
    } else {
        SUGGESTIONS_ABOVE_MATCHES
    };
    let mut rows: Vec<_> = fitting(&app.suggestions, &app.suggestions_from, &app.query)
        .take(suggestions)
        .map(|text| Row::words(Pick::Suggestion, Icon::Search, text))
        .collect();
    rows.extend(matches.iter().enumerate().map(|(index, entry)| Row {
        heading: (index == 0).then_some("In your library"),
        ..Row::entry(Pick::Match(index), entry)
    }));
    rows
}

/// Ask before clearing the recent searches out of an account too.
pub(crate) fn clear_modal(app: &mut App, ui: &mut Ui) {
    if !app.clear_recents_asked {
        return;
    }
    let accounts: Vec<_> = app
        .synced_accounts()
        .into_iter()
        .map(crate::model::Provider::name)
        .collect();
    match super::playlist::confirm_modal(
        app,
        ui,
        "ytm-clear-recents-modal",
        "Clear recent searches?",
        &format!("Also clears them from {}.", accounts.join(" and ")),
        "Clear",
    ) {
        Some(true) => app.clear_recent_searches(),
        Some(false) => app.clear_recents_asked = false,
        None => {}
    }
}

/// The text field, and the panel it grows into. Split from [`search_field`] so a headless test
/// can drive it without a whole `App`.
pub(crate) fn search_box(
    ui: &mut Ui,
    p: &Palette,
    pill: Rect,
    state: &mut BoxState<'_>,
) -> BoxOutcome {
    let mut out = BoxOutcome::default();
    let focused = ui.memory(|m| m.has_focus(search_id()));
    if !focused || *state.dismissed || state.rows.is_empty() {
        closed(ui, p, pill, focused, state, &mut out);
        return out;
    }

    // Consume the list-navigation keys *before* the field so they drive the list rather than the
    // caret; Left/Right are left alone, so editing still feels normal.
    let (up, down, enter, esc) = ui.input_mut(|i| {
        let mut key = |key| i.consume_key(egui::Modifiers::NONE, key);
        (
            key(egui::Key::ArrowUp),
            key(egui::Key::ArrowDown),
            key(egui::Key::Enter),
            key(egui::Key::Escape),
        )
    });
    // `None` until an arrow key picks a row: the list opens with nothing highlighted, so Enter
    // searches what was typed and the first Down lands on the first row.
    let cursor = state.cursor.filter(|&i| i < state.rows.len());

    let screen = ui.ctx().content_rect();
    let width = PANEL_W.min(screen.width() - 2.0 * PANEL_MARGIN);
    let left = pill.left().min(screen.right() - PANEL_MARGIN - width);
    let detached = p.glow.is_some() && pill.width() >= 210.0;
    let top = egui::pos2(
        left,
        if detached {
            pill.bottom() + 7.0
        } else {
            pill.top()
        },
    );
    // egui first lays an area out disabled, only to measure it, and a disabled field gives up
    // focus. For that pass the field stays in the bar.
    let area = panel_id();
    let measured = egui::AreaState::load(ui.ctx(), area).is_some_and(|area| area.size.is_some());
    if detached || !measured {
        closed(ui, p, pill, focused, state, &mut out);
    }
    let mut chosen = None;
    let panel = egui::Area::new(area)
        .order(egui::Order::Foreground)
        .fixed_pos(top)
        .constrain(false)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            widgets::menu_frame(ui, p)
                .corner_radius(CornerRadius::same(PANEL_RADIUS))
                .inner_margin(egui::Margin::ZERO)
                .show(ui, |ui| {
                    crate::chrome::glass::menu(ui, p, |ui| {
                        ui.set_width(width - 2.0);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if !detached {
                            ui.allocate_exact_size(vec2(width - 2.0, HEIGHT - 1.0), Sense::hover());
                            let bar = Rect::from_min_size(top, vec2(width, HEIGHT));
                            if measured {
                                field(ui, p, bar, state, &mut out);
                            }
                            divider(ui, p);
                        }
                        chosen = list(ui, p, cursor, screen.bottom(), state, &mut out);
                        divider(ui, p);
                        footer(ui, p, state, &mut out);
                    })
                });
        })
        .response
        .rect;
    out.panel = Some(panel);

    if out.typed {
        // Enter can land in the same frame as the last of the text.
        out.submit |= enter && !state.query.trim().is_empty();
        *state.dismissed |= out.submit;
        return out;
    }
    if enter {
        match cursor {
            Some(row) => chosen = Some(row),
            None => out.submit = !state.query.trim().is_empty(),
        }
    }
    if let Some(row) = chosen.map(|index| &state.rows[index]) {
        if row.words {
            state.query.clone_from(&row.title);
            caret_to_end(ui.ctx(), state.query);
            out.submit = true;
        } else {
            out.open = Some(row.pick);
        }
    }
    if out.submit || out.open.is_some() || out.play.is_some() || out.clear_recents || esc {
        *state.dismissed = true;
        *state.cursor = None;
        // Clearing may ask first, in a dialog that must not end up under the panel.
        if out.open.is_some() || out.play.is_some() || out.clear_recents {
            ui.memory_mut(|m| m.surrender_focus(search_id()));
        }
    } else if out.remove.is_some() {
        *state.cursor = None;
        ui.memory_mut(|m| m.request_focus(search_id()));
    } else if up || down {
        *state.cursor = step_cursor(cursor, down, state.rows.len());
    } else if ui.input(|i| {
        i.pointer.any_click()
            && i.pointer
                .interact_pos()
                .is_some_and(|at| panel.contains(at))
    }) {
        // A click between the rows takes focus from the field, which would close the panel.
        ui.memory_mut(|m| m.request_focus(search_id()));
    }
    out
}

fn closed(
    ui: &mut Ui,
    p: &Palette,
    pill: Rect,
    focused: bool,
    state: &mut BoxState<'_>,
    out: &mut BoxOutcome,
) {
    let hovered = ui.rect_contains_pointer(pill);
    let lit = ui
        .ctx()
        .animate_bool_with_time(search_id().with("lit"), hovered || focused, 0.12);
    let radius = CornerRadius::same((HEIGHT / 2.0) as u8);
    if p.glow.is_some() {
        ui.painter()
            .rect_filled(pill, radius, p.control_fill(0.55 * lit));
        crate::chrome::glass::rim(ui.painter(), p, pill, HEIGHT * 0.5, 0.55 + 0.3 * lit);
        if focused {
            ui.painter().rect_stroke(
                pill,
                radius,
                egui::Stroke::new(1.0, p.accent.gamma_multiply(0.4)),
                egui::StrokeKind::Inside,
            );
        }
    } else {
        ui.painter().rect(
            pill,
            radius,
            p.control_fill(lit),
            egui::Stroke::new(
                1.0,
                if focused {
                    p.outline
                } else {
                    p.glass(p.surface)
                },
            ),
            egui::StrokeKind::Inside,
        );
    }
    let response = field(ui, p, pill, state, out);
    // With no panel open Enter is the field's own: search exactly what was typed.
    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        out.submit = !state.query.trim().is_empty();
    }
}

/// The magnifier, the text and the button that empties it, in the same place whether or not the
/// panel is open around them.
fn field(
    ui: &mut Ui,
    p: &Palette,
    bar: Rect,
    state: &mut BoxState<'_>,
    out: &mut BoxOutcome,
) -> egui::Response {
    Icon::Search.image(p.secondary, 16.0).paint_at(
        ui,
        Rect::from_center_size(bar.left_center() + vec2(18.0, 0.0), vec2(16.0, 16.0)),
    );
    let inner = Rect::from_min_max(
        bar.left_center() + vec2(34.0, -HEIGHT / 2.0),
        bar.right_center() + vec2(-36.0, HEIGHT / 2.0),
    );
    let mut field_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let response = field_ui.add(
        egui::TextEdit::singleline(&mut *state.query)
            .id(search_id())
            .hint_text("What do you want to play?")
            .desired_width(inner.width())
            .frame(egui::Frame::NONE)
            .font(theme::regular(13.0)),
    );
    if response.changed() {
        out.typed = true;
        *state.cursor = None;
        // Pasting a complete video link opens its result immediately.
        if ui.input(|i| {
            i.events
                .iter()
                .any(|event| matches!(event, egui::Event::Paste(_)))
        }) && crate::app::youtube_link::from_link(state.query).is_some()
        {
            out.submit = true;
        }
    }
    if response.changed() || response.gained_focus() || response.clicked() {
        *state.dismissed = out.submit;
    }
    if !state.query.is_empty() {
        let rect = Rect::from_center_size(bar.right_center() - vec2(18.0, 0.0), vec2(24.0, 24.0));
        if cross(ui, p, rect, search_id().with("empty"), "Clear the search").clicked() {
            state.query.clear();
            out.typed = true;
            *state.cursor = None;
            *state.dismissed = false;
            ui.memory_mut(|m| m.request_focus(search_id()));
        }
    }
    response
}

fn divider(ui: &mut Ui, p: &Palette) {
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    if p.glow.is_some() {
        ui.painter().rect_filled(
            line.shrink2(vec2(16.0, 0.0)),
            0.0,
            p.text.gamma_multiply(0.1),
        );
    } else {
        ui.painter()
            .rect_filled(line, 0.0, p.outline.gamma_multiply(0.55));
    }
}

/// The rows. Returns the one that was clicked.
fn list(
    ui: &mut Ui,
    p: &Palette,
    cursor: Option<usize>,
    bottom: f32,
    state: &mut BoxState<'_>,
    out: &mut BoxOutcome,
) -> Option<usize> {
    let mut chosen = None;
    let room = bottom - ui.cursor().top() - FOOTER_H - 2.0 * PANEL_MARGIN;
    let max_height = (RECENTS_IN_VIEW * ROW_H + 2.0 * LIST_PAD).min(room.max(ROW_H));
    let from = widgets::painted_so_far(ui);
    let shown_id = search_id().with("cursor-scrolled-to");
    if cursor.is_none() {
        ui.data_mut(|d| d.remove::<usize>(shown_id));
    }
    let typed = state.query.trim().to_owned();
    let output = egui::ScrollArea::vertical()
        .id_salt(typed.is_empty())
        .max_height(max_height)
        .auto_shrink([false, true])
        // An arrow press lands on its row at once, the way a menu moves.
        .animated(false)
        .show(ui, |ui| {
            ui.add_space(LIST_PAD);
            for (index, row) in state.rows.iter().enumerate() {
                if let Some(heading) = row.heading {
                    let (rect, _) = ui
                        .allocate_exact_size(vec2(ui.available_width(), HEADING_H), Sense::hover());
                    ui.painter().text(
                        rect.left_center() + vec2(16.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        heading,
                        theme::regular(12.0),
                        p.secondary,
                    );
                }
                let (full, _) = ui
                    .allocate_exact_size(vec2(ui.available_width(), row.height()), Sense::hover());
                let kind = std::mem::discriminant(&row.pick);
                let id = search_id().with((kind, row.words, &row.key));
                let response = ui.interact(full, id, Sense::click());
                let rect = full.shrink2(vec2(LIST_PAD, 0.0));
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &row.title)
                });
                out.rows.push(rect);
                let selected = cursor == Some(index);
                // Once per arrow move, so the wheel is free while a row stays picked.
                if selected && ui.data(|d| d.get_temp::<usize>(shown_id)) != Some(index) {
                    response.scroll_to_me(None);
                    ui.data_mut(|d| d.insert_temp(shown_id, index));
                }
                if ui.is_rect_visible(full) {
                    draw_row(
                        ui, p, rect, row, &response, selected, &typed, state.art, out,
                    );
                }
                if response.clicked() && out.remove.is_none() && out.play.is_none() {
                    chosen = Some(index);
                }
            }
            ui.add_space(LIST_PAD);
        });
    widgets::fade_scroll_edges(ui, from, &output, state.fade);
    out.list = Some(output.inner_rect);
    chosen
}

#[allow(clippy::too_many_arguments)]
fn draw_row(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    row: &Row,
    response: &egui::Response,
    selected: bool,
    typed: &str,
    art: &mut dyn FnMut(&egui::Context, &Arc<str>) -> Option<egui::TextureHandle>,
    out: &mut BoxOutcome,
) {
    // The buttons sit on the row, so pointing at one keeps the row lit and its buttons up.
    let lit = selected || ui.rect_contains_pointer(rect);
    let t = widgets::lit(ui, response).max(if lit { 1.0 } else { 0.0 });
    if t > 0.001 {
        let fill = if p.glow.is_some() {
            p.accent
                .gamma_multiply((if selected { 0.18 } else { 0.11 }) * t)
        } else {
            widgets::mix(p.surface, p.surface_hover, t)
        };
        ui.painter().rect_filled(rect, p.highlight_radius(), fill);
    }
    let slot = Rect::from_center_size(
        rect.left_center() + vec2(10.0 + ART / 2.0, 0.0),
        vec2(ART, ART),
    );
    match &row.lead {
        Lead::Icon(icon) => icon
            .image(p.secondary, 16.0)
            .paint_at(ui, Rect::from_center_size(slot.center(), vec2(16.0, 16.0))),
        Lead::Art(url, shape) => {
            let texture = url.as_ref().and_then(|url| art(ui.ctx(), url));
            widgets::paint_art(ui, p, slot, texture.as_ref(), *shape);
            if url.is_none() && matches!(shape, ArtShape::Circle) {
                Icon::CircleUser
                    .image(p.secondary, 20.0)
                    .paint_at(ui, Rect::from_center_size(slot.center(), vec2(20.0, 20.0)));
            }
        }
    }

    let mut right = rect.right() - 10.0;
    if let Some(source) = row
        .source
        .and_then(|source| widgets::visible_source_badge(ui, source))
    {
        let at = egui::pos2(right - 16.0, rect.center().y);
        widgets::source_badge(ui, p, at, source, response.id.with("source"));
        right -= 26.0;
    }
    if row.removable() {
        let button =
            Rect::from_center_size(egui::pos2(right - 12.0, rect.center().y), vec2(24.0, 24.0));
        out.removes.push(button);
        if lit {
            let label = format!("Remove {}", row.title);
            if cross(ui, p, button, response.id.with("remove"), &label).clicked()
                && let Pick::Recent(index) = row.pick
            {
                out.remove = Some(index);
            }
        }
        right -= 30.0;
    }
    if row.playable {
        let button =
            Rect::from_center_size(egui::pos2(right - 14.0, rect.center().y), vec2(28.0, 28.0));
        out.plays.push(button);
        if lit {
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(button));
            let play = widgets::play_button(&mut ui, p, false, button.width())
                .on_hover_text(format!("Play {}", row.title));
            if play.clicked() {
                out.play = Some(row.pick);
            }
        }
        right -= 34.0;
    }

    let x = slot.right() + 12.0;
    let width = (right - 4.0 - x).max(0.0);
    let line = |y: f32| egui::pos2(x, rect.center().y + y);
    if row.detail.is_empty() {
        words(ui, p, line(0.0), width, &row.title, typed);
        return;
    }
    let title = widgets::truncate_to(ui, &row.title, theme::medium(13.0), width);
    crate::emoji::paint_line(ui, line(-9.0), &title, theme::medium(13.0), p.text);
    let detail = widgets::truncate_to(ui, &row.detail, theme::regular(12.0), width);
    crate::emoji::paint_line(ui, line(9.0), &detail, theme::regular(12.0), p.secondary);
}

/// Words to search for: what was already typed is quiet, and what they add stands out.
fn words(ui: &Ui, p: &Palette, at: egui::Pos2, width: f32, text: &str, typed: &str) {
    let text = widgets::truncate_to(ui, text, theme::regular(13.0), width);
    let split = typed_part(&text, typed);
    if split == 0 {
        crate::emoji::paint_line(ui, at, &text, theme::regular(13.0), p.text);
        return;
    }
    let end = crate::emoji::paint_line(ui, at, &text[..split], theme::regular(13.0), p.secondary);
    crate::emoji::paint_line(
        ui,
        at + vec2(end, 0.0),
        &text[split..],
        theme::semibold(13.0),
        p.text,
    );
}

/// The suggestions that go with what is typed now. While newer ones are fetched that is the ones
/// that still begin with it, so the list neither flickers nor offers something else.
fn fitting<'a>(
    suggestions: &'a [String],
    from: &'a str,
    typed: &'a str,
) -> impl Iterator<Item = &'a String> {
    let current = from == typed;
    suggestions
        .iter()
        .filter(move |text| current || typed_part(text, typed.trim()) > 0)
}

/// How many bytes of `text` repeat `typed` from its start, or none unless all of it does.
fn typed_part(text: &str, typed: &str) -> usize {
    let mut letters = text.char_indices();
    for wanted in typed.chars() {
        match letters.next() {
            Some((_, letter)) if letter.to_lowercase().eq(wanted.to_lowercase()) => {}
            _ => return 0,
        }
    }
    letters.next().map_or(text.len(), |(at, _)| at)
}

fn footer(ui: &mut Ui, p: &Palette, state: &BoxState<'_>, out: &mut BoxOutcome) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), FOOTER_H), Sense::click());
    out.footer = Some(rect);
    let recents = state.query.trim().is_empty();
    let label = if recents {
        "Clear recent searches".to_owned()
    } else {
        format!("All results for “{}”", state.query.trim())
    };
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.as_str()));
    let color = widgets::mix(
        if recents { p.secondary } else { p.text },
        p.text,
        widgets::lit(ui, &response),
    );
    let font = theme::regular(if recents { 12.0 } else { 13.0 });
    let mut right = rect.right() - 16.0;
    if !recents {
        let key = "Enter";
        let key_font = theme::medium(11.0);
        let width = widgets::text_width(ui, key, &key_font) + 12.0;
        let chip = Rect::from_min_size(
            egui::pos2(right - width, rect.center().y - 9.0),
            vec2(width, 18.0),
        );
        ui.painter()
            .rect_filled(chip, theme::RADIUS_SMALL, p.surface_hover);
        ui.painter().text(
            chip.center(),
            egui::Align2::CENTER_CENTER,
            key,
            key_font,
            p.secondary,
        );
        right -= width + 12.0;
    }
    let text = widgets::truncate_to(ui, &label, font.clone(), right - rect.left() - 16.0);
    crate::emoji::paint_line(ui, rect.left_center() + vec2(16.0, 0.0), &text, font, color);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        if recents {
            out.clear_recents = true;
        } else {
            out.submit = true;
        }
    }
}

/// A small round ✕, drawn rather than the icon's 12 px raster, which came out spiky.
fn cross(ui: &Ui, p: &Palette, rect: Rect, id: egui::Id, label: &str) -> egui::Response {
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    let t = widgets::lit(ui, &response);
    if t > 0.001 {
        ui.painter().circle_filled(
            rect.center(),
            11.0,
            widgets::mix(p.surface_hover, p.surface_active, t),
        );
    }
    let stroke = egui::Stroke::new(1.5, widgets::mix(p.secondary, p.text, t));
    let c = rect.center();
    for d in [vec2(3.5, 3.5), vec2(3.5, -3.5)] {
        ui.painter().line_segment([c - d, c + d], stroke);
        for end in [c - d, c + d] {
            ui.painter().circle_filled(end, 0.75, stroke.color);
        }
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// After the field's text is swapped for a picked row, put its caret at the end with nothing
/// selected. egui keeps the old caret otherwise, left where the typed prefix ended.
fn caret_to_end(ctx: &egui::Context, text: &str) {
    let mut field = egui::TextEdit::load_state(ctx, search_id()).unwrap_or_default();
    let end = egui::text::CCursor::new(text.chars().count());
    field
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(end)));
    field.store(ctx, search_id());
}

/// Move the highlight: Down from nothing picks the first row, Up from nothing the last; Up from
/// the first clears the highlight again, so it can always be dismissed without touching the
/// text. `None` means nothing is highlighted, the state the list opens in.
fn step_cursor(cursor: Option<usize>, down: bool, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match (cursor, down) {
        (None, true) => Some(0),
        (None, false) => Some(len - 1),
        (Some(i), true) => Some((i + 1).min(len - 1)),
        (Some(0), false) => None,
        (Some(i), false) => Some(i - 1),
    }
}

#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "ui-check"))]
mod ui_check;
