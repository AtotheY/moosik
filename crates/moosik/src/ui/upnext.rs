//! The queue: what is playing, and what follows.
//!
//! Reuses `spec_rows` so virtualisation, links and art budgets apply unchanged.
//!
//! No rating thumbs here (`show_rating: false`). This is a list of what happens next, and a
//! column of controls repeated down it is noise; rating a queued song is one right-click away.

use super::queue_edit::{self, Scope};
use crate::app::{App, RepeatMode, SessionMember};
use crate::icons::Icon;
use crate::theme;
use crate::ui::{ListClick, RowSpec, is_active, spec_rows, track_subtitle_no_album};
use crate::widgets::{self, ArtShape, MenuPopup};
use crate::{backend::Backend, images::Images};

pub fn panel(app: &mut App, ui: &mut egui::Ui) {
    let card = widgets::card_rect(ui.available_rect_before_wrap(), theme::CARD_INSET);
    let _edge = (!app.fs.open).then(|| widgets::CardEdge::new(ui, card, &app.palette));
    widgets::clip_card_content(ui, card, theme::CARD_INSET_X, &app.palette);

    let mut area = egui::ScrollArea::vertical()
        .id_salt("upnext")
        .auto_shrink([false, false]);
    if app.queue_scroll_reset {
        area = area.vertical_scroll_offset(0.0);
        app.queue_scroll_reset = false;
    }
    let from = widgets::painted_so_far(ui);
    let out = area.show(ui, |ui| {
        ui.add_space(12.0);
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(4, 0))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("Queue")
                        .font(theme::bold(theme::SECTION_PT))
                        .color(app.palette.text),
                );
                ui.add_space(12.0);
                queue_contents(app, ui, false);
            });
        ui.add_space(12.0);
    });
    // Where the list is scrolled to, for the fullscreen view's edge fades: they only belong where
    // there is more to scroll to.
    app.fs.queue_scroll = (
        out.state.offset.y,
        out.content_size.y,
        out.inner_rect.height(),
    );
    // The card fades its list at an end with more of it past that end. Not in the fullscreen
    // drawer, which fades the whole panel itself: twice would double it.
    if !app.fs.open {
        widgets::fade_scroll_edges(ui, from, &out, widgets::scroll_fade(&app.settings));
    }
    // The card's rounded corners, over everything the queue drew: the list runs to the card's
    // top and bottom edges now.
    // Not in the fullscreen drawer: it is a card on a tinted background, held in from its own
    // rounded ends, and the gutter colour would show as a notch at each corner.
    if !app.fs.open {
        widgets::paint_corner_notches(ui, card, theme::CARD_INSET_X, &app.palette);
    }
}

const AVATAR: f32 = 24.0;
const AVATAR_GAP: f32 = 4.0;

// Anchor the header and both kinds of track credit to the same card edge. egui
// includes the stroke in a frame's inset, even when the inner margin is zero.
fn with_avatar_inset(mut frame: egui::Frame) -> egui::Frame {
    frame.inner_margin.right = (theme::ROW_LEFT_INSET - frame.stroke.width).round() as i8;
    frame
}

const CREDIT_SLOT: widgets::RowSlot = widgets::RowSlot::Trailing(AVATAR + AVATAR_GAP);

fn avatar(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    images: &mut Images,
    backend: &Backend,
    member: &SessionMember,
    label: &str,
) {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(AVATAR), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        if let Some(tex) =
            crate::ui::art_texture(images, backend, ui.ctx(), member.photo.as_ref(), AVATAR)
        {
            widgets::paint_art(ui, p, rect, Some(tex), ArtShape::Circle);
        } else {
            ui.painter()
                .circle_filled(rect.center(), AVATAR / 2.0, p.surface_active);
            let initial = member
                .name
                .chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string();
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                initial,
                theme::semibold(12.0),
                p.text,
            );
        }
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Image, true, label));
    response.on_hover_text(label);
}

fn playing_header(app: &mut App, ui: &mut egui::Ui, title: &str, page: bool) {
    if page {
        ui.add_space(20.0);
    }
    let p = app.palette;
    let room = app.together.snapshot();
    let height = if room.is_some() {
        AVATAR
    } else {
        ui.spacing().interact_size.y
    };
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            if !page {
                ui.add_space(theme::ROW_LEFT_INSET);
            }
            let text = egui::RichText::new(title);
            ui.label(if page {
                text.font(theme::bold(theme::SECTION_PT)).color(p.text)
            } else {
                text.font(theme::semibold(12.0)).color(p.secondary)
            });
            let Some(room) = room else {
                return;
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = AVATAR_GAP;
                let slots =
                    ((ui.available_width() + AVATAR_GAP) / (AVATAR + AVATAR_GAP)).floor() as usize;
                let members = &room.members;
                let visible = if members.len() <= slots {
                    members.len()
                } else {
                    slots.saturating_sub(1)
                };
                let label = |member: &SessionMember| {
                    let role = match (member.id == 0, member.id == room.you) {
                        (true, true) => " (you, host)",
                        (true, false) => " (host)",
                        (false, true) => " (you)",
                        _ => "",
                    };
                    format!("{}{role}", member.name)
                };
                if visible < members.len() {
                    let names = members[visible..]
                        .iter()
                        .map(label)
                        .collect::<Vec<_>>()
                        .join("\n");
                    ui.allocate_ui_with_layout(
                        egui::Vec2::splat(AVATAR),
                        egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                        |ui| {
                            ui.label(
                                egui::RichText::new(format!("+{}", members.len() - visible))
                                    .font(theme::semibold(12.0))
                                    .color(p.secondary),
                            )
                            .on_hover_text(names)
                        },
                    );
                }
                for member in members[..visible].iter().rev() {
                    avatar(
                        ui,
                        &p,
                        &mut app.images,
                        &app.backend,
                        member,
                        &label(member),
                    );
                }
            });
        },
    );
    if page {
        ui.add_space(8.0);
    }
}

/// The track the transport is on, above the list of what follows it.
fn now_playing(app: &mut App, ui: &mut egui::Ui, page: bool) {
    let Some(track) = app.q.current_track().cloned() else {
        if app.room_snapshot().is_some() {
            with_avatar_inset(egui::Frame::NONE)
                .show(ui, |ui| playing_header(app, ui, "Listening session", page));
        }
        return;
    };
    let credit = app
        .room_snapshot()
        .and_then(|room| room.playing_credit(&track.video_id))
        .map(|(member, label)| (member.clone(), label));
    // Namespaced under its own id: this row and "Next up"'s first row both start their own
    // `spec_rows` call at index 0, so without this their title/artist links resolve to the
    // exact same widget id (`ui.id()` is the same parent for both — they're sequential calls on
    // the same `Ui`, not separately salted children) and neither one's link reliably works.
    let signed_in = app.signed_in();
    let mut frame = egui::Frame::new()
        .fill(app.palette.surface)
        .corner_radius(theme::RADIUS)
        .inner_margin(egui::Margin {
            top: 8,
            ..egui::Margin::ZERO
        });
    if app.room_snapshot().is_some() {
        frame = with_avatar_inset(frame);
    }
    let clicked = frame
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            playing_header(app, ui, "Now playing", false);
            ui.push_id("now-playing", |ui| {
                let App {
                    palette,
                    images,
                    backend,
                    stats,
                    liked,
                    now,
                    library,
                    ..
                } = app;
                super::spec_rows_with_slot(
                    ui,
                    palette,
                    images,
                    backend,
                    stats,
                    liked,
                    1,
                    true,
                    |_| queue_row(&track, now, &library.playlists.items, signed_in, None, None),
                    |_| {
                        if credit.is_some() {
                            CREDIT_SLOT
                        } else {
                            widgets::RowSlot::Trailing(0.0)
                        }
                    },
                    |ui, images, _| {
                        if let Some((member, label)) = &credit {
                            avatar(ui, palette, images, backend, member, label);
                        }
                    },
                )
            })
            .inner
        })
        .inner;
    if !app.video_open && track.room_video {
        ui.add_space(4.0);
        if widgets::outline_button(ui, &app.palette, "Watch video").clicked() {
            app.toggle_video();
        }
    }
    if let Some(action) = clicked.action {
        app.row_action(action);
    }
    match clicked.click {
        Some(ListClick::Link(route)) => app.navigate(route),
        // Elsewhere on the row: it's already what's playing, so a click means pause/resume,
        // same as clicking it anywhere else it appears.
        Some(ListClick::Row(_)) => app.toggle_playback(),
        None => {}
    }
}

/// The full queue uses the same live ordering and actions as the compact panel.
pub fn page(app: &mut App, ui: &mut egui::Ui) {
    crate::ui::page_scroll(app, "queue-page").show(ui, |ui| {
        crate::ui::page_title(ui, &app.palette, "Queue");
        if !app.q.is_empty()
            || app
                .room_snapshot()
                .is_some_and(|room| !room.queue.is_empty())
        {
            if widgets::pill_button(ui, &app.palette, "Save as private playlist").clicked() {
                let tracks = app
                    .q
                    .current_track()
                    .cloned()
                    .into_iter()
                    .chain(
                        app.room_snapshot()
                            .into_iter()
                            .flat_map(|room| room.queue.iter().map(|e| e.song.track())),
                    )
                    .chain(
                        app.q
                            .upcoming(app.repeat, app.radio.as_ref().map(|r| &r.chosen))
                            .into_iter()
                            .map(|i| app.q.tracks()[i].clone()),
                    )
                    .collect();
                app.new_private_playlist(tracks, None);
            }
            ui.add_space(12.0);
        }
        queue_contents(app, ui, true);
    });
}

fn session_queue(app: &mut App, ui: &mut egui::Ui, page: bool) {
    if app.room_snapshot().is_none() && !app.following() {
        return;
    }
    let p = app.palette;
    let title = if app.room_snapshot().is_some() {
        "Session queue"
    } else {
        "Listening along"
    };
    ui.add_space(if page { 20.0 } else { 8.0 });
    let following = app.following();
    let mut leave = false;
    let leave_button = |ui: &mut egui::Ui| {
        if following {
            leave = widgets::outline_button(ui, &p, "Leave")
                .on_hover_text("Leave listening session and return to your queue")
                .clicked();
        }
    };
    let room = app
        .together
        .snapshot()
        .map(|room| (room, room.queue_stamp(app.together.session_id())));
    let mut previous_order = None;
    if let Some((room, stamp)) = room.filter(|(room, _)| room.can_edit_queue) {
        let entries: Vec<_> = room.queue.iter().map(|e| e.entry as usize).collect();
        previous_order = queue_edit::sync_order(Scope::Session, ui.ctx(), stamp.value(), &entries);
        queue_edit::toolbar(
            Scope::Session,
            ui,
            &p,
            title,
            room.undo_edit.is_some(),
            leave_button,
        );
    } else {
        ui.horizontal(|ui| {
            ui.label(if page {
                egui::RichText::new(title)
                    .font(theme::bold(theme::SECTION_PT))
                    .color(p.text)
            } else {
                egui::RichText::new(title)
                    .font(theme::semibold(12.0))
                    .color(p.secondary)
            });
            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center),
                leave_button,
            );
        });
    }
    if leave {
        app.leave_room();
        app.toast("Left listening session");
        return;
    }
    ui.add_space(if page { 8.0 } else { 4.0 });
    let room = app
        .together
        .snapshot()
        .map(|room| (room, room.queue_stamp(app.together.session_id())));
    let Some((room, stamp)) = room else {
        return;
    };
    let signed_in = app.signed_in();
    let tracks: Vec<_> = room.queue.iter().map(|entry| entry.song.track()).collect();
    let box_response = with_avatar_inset(
        egui::Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.outline))
            .corner_radius(theme::RADIUS)
            .inner_margin(4),
    )
    .show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        let list_id = ui.id();
        let list_top = ui.cursor().top();
        if room.can_edit_queue {
            queue_edit::prepare_rows(Scope::Session, ui, previous_order);
        } else {
            super::song_drag::sync_list_order(ui.ctx(), list_id, stamp);
        }
        if tracks.is_empty() {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), theme::ROW_HEIGHT),
                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    ui.label(
                        egui::RichText::new("Drop songs here")
                            .font(theme::medium(13.0))
                            .color(p.secondary),
                    );
                },
            );
            return (list_id, None);
        }
        let clicked = super::spec_rows_with_slot(
            ui,
            &p,
            &mut app.images,
            &app.backend,
            &mut app.stats,
            &app.liked,
            tracks.len(),
            true,
            |i| {
                queue_row(
                    &tracks[i],
                    &app.now,
                    &app.library.playlists.items,
                    signed_in,
                    room.can_edit_queue.then(|| room.queue[i].entry as usize),
                    None,
                )
            },
            |_| CREDIT_SLOT,
            |ui, images, i| {
                let member = &room.queue[i].by;
                avatar(
                    ui,
                    &p,
                    images,
                    &app.backend,
                    member,
                    &format!("Added by {}", member.name),
                );
            },
        );
        if room.can_edit_queue {
            queue_edit::drop_target(Scope::Session, ui, &p, list_top, tracks.len());
        }
        (list_id, Some(clicked))
    });
    let (list_id, clicked) = box_response.inner;
    let accepts = super::song_drag::payload(ui.ctx())
        .is_some_and(|drag| drag.source != list_id && drag.session_eligible());
    let dropped = super::song_drag::target(ui, &p, box_response.response.rect, accepts);
    let edit = room
        .can_edit_queue
        .then(|| queue_edit::take_action(Scope::Session, ui.ctx()))
        .flatten();
    if let Some(edit) = edit {
        app.edit_session_queue(edit);
    } else if let Some(clicked) = clicked {
        match clicked.click {
            Some(ListClick::Row(i)) if app.hosting() => {
                let entry = room.queue[i].entry;
                app.play_session_entry(entry);
            }
            Some(ListClick::Row(i)) if room.queue[i].song.is_watch_video() => {
                app.toast("The host controls playback. Use Next to skip together.");
            }
            Some(ListClick::Row(i)) => app.play_row(tracks, i),
            Some(ListClick::Link(route)) => app.navigate(route),
            None => {}
        }
        if let Some(action) = clicked.action {
            if let super::RowAction::RemoveFromQueue(entry) = action {
                app.edit_session_queue(queue_edit::Action::Remove {
                    stamp: stamp.value(),
                    indices: vec![entry],
                });
            } else {
                app.row_action(action);
            }
        }
    }
    if let Some(tracks) = dropped {
        for track in tracks {
            app.add_session_song(&track);
        }
    }
}

fn filter_group(filter: &crate::innertube::MixFilter) -> &'static str {
    match filter.label.to_ascii_lowercase().as_str() {
        "all" | "familiar" | "discover" | "blend" => "Song selection",
        "popular" | "deep cuts" | "new releases" => "Popularity & releases",
        "downbeat" | "upbeat" | "pump-up" | "workout" | "chill" | "focus" => "Mood",
        label
            if label
                .strip_suffix('s')
                .is_some_and(|year| year.len() == 4 && year.parse::<u16>().is_ok()) =>
        {
            "Decade"
        }
        _ if filter.target.playlist_id.starts_with("RDATg") => "Genre",
        _ => "More filters",
    }
}

fn mix_option(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    label: &str,
    selected: bool,
    segment: Option<f32>,
) -> egui::Response {
    let font = theme::semibold(13.0);
    let width = segment.unwrap_or_else(|| {
        (widgets::text_width(ui, label, &font) + 24.0).min(ui.max_rect().width())
    });
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let t = widgets::fade(
            ui,
            response.id.with("lit"),
            response.hovered() || response.has_focus(),
        );
        let (fill, fg) = if selected {
            (widgets::mix(p.accent, p.accent_hover, t), p.on_accent)
        } else {
            let base = if segment.is_some() { 0.0 } else { 0.085 };
            (
                p.text.gamma_multiply(base + t * 0.09),
                widgets::mix(
                    p.secondary,
                    p.text,
                    if segment.is_some() { t } else { 0.7 + 0.3 * t },
                ),
            )
        };
        ui.painter().rect_filled(rect, 15, fill);
        let text = widgets::truncate_to(ui, label, font.clone(), width - 12.0);
        ui.painter().text(
            rect.center() + widgets::press_offset(&response),
            egui::Align2::CENTER_CENTER,
            text.as_ref(),
            font,
            fg,
        );
        if text != label {
            return response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(label);
        }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn mix_picker(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    filters: &[crate::innertube::MixFilter],
    loading: bool,
    fade: f32,
) -> Option<usize> {
    if filters.len() < 2 {
        return None;
    }
    let selected = filters
        .iter()
        .find(|f| f.selected && !f.label.eq_ignore_ascii_case("all"));
    let label = if loading {
        "Tuning…"
    } else {
        selected.map_or("Tune mix", |f| &f.label)
    };
    let glass = p.glow.is_some();
    let font = theme::semibold(13.0);
    let width = widgets::text_width(ui, label, &font) + 48.0;
    let queue_actions = 2.0 * (30.0 + ui.spacing().item_spacing.x);
    let compact =
        label.chars().count() > 16 || ui.available_width() < (width + queue_actions).max(149.0);
    let trigger = if compact {
        widgets::icon_chip(ui, p, Icon::SlidersHorizontal, 16.0)
    } else if glass {
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, 32.0), egui::Sense::click());
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
        let t = widgets::fade(
            ui,
            response.id.with("lit"),
            open || response.hovered() || response.has_focus(),
        );
        ui.painter().rect_filled(rect, 16, p.control_fill(t));
        crate::chrome::glass::rim(ui.painter(), p, rect, 16.0, 0.7);
        let origin = rect.left_center() + widgets::press_offset(&response);
        Icon::SlidersHorizontal.image(p.accent, 15.0).paint_at(
            ui,
            egui::Rect::from_center_size(origin + egui::vec2(18.0, 0.0), egui::Vec2::splat(15.0)),
        );
        ui.painter().text(
            origin + egui::vec2(33.0, 0.0),
            egui::Align2::LEFT_CENTER,
            label,
            font,
            p.text,
        );
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        let response = widgets::outline_button(ui, p, &format!("    {label}"));
        Icon::SlidersHorizontal.image(p.secondary, 12.0).paint_at(
            ui,
            egui::Rect::from_center_size(
                response.rect.left_center() + egui::vec2(12.0, 0.0),
                egui::Vec2::splat(12.0),
            ),
        );
        response
    }
    .on_hover_text(format!(
        "Tune mix · {}",
        selected.map_or("All", |f| &f.label)
    ));
    trigger.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Tune mix"));
    let mut picked = None;
    let screen = ui.ctx().content_rect();
    let space = (screen.bottom() - trigger.rect.bottom()).max(trigger.rect.top() - screen.top());
    let frame = if glass {
        widgets::menu_frame(ui, p)
            .inner_margin(14)
            .corner_radius(theme::PANEL_RADIUS)
    } else {
        widgets::menu_frame(ui, p)
    };
    let gap = if glass { 8.0 } else { 0.0 };
    let margin = frame.total_margin().sum();
    let menu_height = (space - margin.y - gap - 6.0).clamp(65.0, if glass { 460.0 } else { 340.0 });
    let width = (if glass { 276.0_f32 } else { 244.0 + margin.x }).min(screen.width() - 16.0);
    egui::Popup::menu(&trigger)
        .frame(frame)
        .gap(gap)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::BOTTOM_END)
        .layout(egui::Layout::top_down(egui::Align::Min))
        .width(width)
        .show_menu(p, |ui| {
            ui.set_width((width - margin.x).max(1.0));
            let from = widgets::painted_so_far(ui);
            let scroll = egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height(menu_height)
                .show(ui, |ui| {
                    let mut first = true;
                    for group in [
                        "Song selection",
                        "Popularity & releases",
                        "Genre",
                        "Mood",
                        "Decade",
                        "More filters",
                    ] {
                        let items: Vec<_> = filters
                            .iter()
                            .enumerate()
                            .filter(|(_, f)| filter_group(f) == group)
                            .collect();
                        if items.is_empty() {
                            continue;
                        }
                        if !first {
                            ui.add_space(if glass { 10.0 } else { 5.0 });
                        }
                        first = false;
                        ui.label(
                            egui::RichText::new(group)
                                .font(theme::semibold(12.0))
                                .color(p.secondary),
                        );
                        let segment_width = (ui.available_width() - 6.0) / items.len() as f32;
                        let segmented = glass
                            && group == "Song selection"
                            && items.len() > 1
                            && items.iter().all(|(_, f)| {
                                widgets::text_width(ui, &f.label, &theme::semibold(13.0)) + 12.0
                                    <= segment_width
                            });
                        let choices = |ui: &mut egui::Ui| {
                            if segmented {
                                ui.spacing_mut().item_spacing.x = 0.0;
                            }
                            for &(i, f) in &items {
                                let chip = if glass {
                                    mix_option(
                                        ui,
                                        p,
                                        &f.label,
                                        f.selected,
                                        segmented.then_some(segment_width),
                                    )
                                } else if f.selected {
                                    widgets::chip(ui, p, &f.label, true)
                                } else {
                                    widgets::outline_button(ui, p, &f.label)
                                };
                                chip.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::Button,
                                        chip.enabled(),
                                        f.selected,
                                        &f.label,
                                    )
                                });
                                if chip.clicked() {
                                    if !f.selected || loading {
                                        picked = Some(i);
                                    }
                                    ui.close();
                                }
                            }
                        };
                        if segmented {
                            egui::Frame::NONE
                                .inner_margin(3)
                                .fill(p.window.gamma_multiply(0.42))
                                .corner_radius(18)
                                .show(ui, |ui| ui.horizontal(choices));
                        } else {
                            ui.horizontal_wrapped(choices);
                        }
                    }
                });
            if glass {
                widgets::fade_scroll_edges(ui, from, &scroll, fade);
            }
        });
    picked
}

fn queue_contents(app: &mut App, ui: &mut egui::Ui, page: bool) {
    let has_current = app.q.current_track().is_some();
    let session_only =
        page && app.q.is_empty() && (app.following() || app.room_snapshot().is_some());
    now_playing(app, ui, page);
    session_queue(app, ui, page);

    let in_room = app.room_snapshot().is_some();
    if session_only || (app.following() && in_room) {
        return;
    }
    if has_current || in_room || app.following() {
        ui.add_space(16.0);
    }

    let upcoming = app
        .q
        .upcoming(app.repeat, app.radio.as_ref().map(|r| &r.chosen));
    let undo = app
        .queue_undo
        .as_ref()
        .is_some_and(|(stamp, _, _)| *stamp == app.q.edit_stamp());
    crate::ui::queue_edit::prepare(Scope::Personal, ui, app.q.edit_stamp(), &upcoming);
    let show_section = has_current || in_room || !upcoming.is_empty() || undo;
    if show_section {
        let title = if in_room { "Personal queue" } else { "Next up" };
        let mut picked = None;
        crate::ui::queue_edit::toolbar(Scope::Personal, ui, &app.palette, title, undo, |ui| {
            if let Some(radio) = app.radio.as_ref().filter(|_| !app.following()) {
                picked = mix_picker(
                    ui,
                    &app.palette,
                    &radio.filters,
                    radio.tuning.is_some(),
                    widgets::scroll_fade(&app.settings),
                )
                .map(|i| radio.filters[i].clone());
            }
        });
        if let Some(filter) = picked {
            app.tune_mix(filter);
        }
        ui.add_space(4.0);
    }

    let list_top = ui.cursor().top();
    if upcoming.is_empty() {
        if !has_current && !in_room {
            empty_state(ui, &app.palette);
        } else if !has_current || app.repeat != RepeatMode::All {
            let message = match app.repeat {
                _ if !has_current => "No songs queued",
                RepeatMode::One => "This song repeats",
                _ if app.autoplay_can_continue() => "Autoplay is on",
                _ => "End of queue",
            };
            ui.label(
                egui::RichText::new(message)
                    .font(theme::regular(13.0))
                    .color(app.palette.secondary),
            );
        }
        if let Some(action) = crate::ui::queue_edit::take_action(Scope::Personal, ui.ctx()) {
            app.edit_queue(action);
        }
    } else {
        next_up(app, ui, &upcoming);
    }
    if has_current && app.repeat == RepeatMode::All {
        repeat_footer(app, ui, upcoming.is_empty());
    }
    if super::song_drag::payload(ui.ctx()).is_some_and(|drag| drag.queue != Some(Scope::Personal))
        && let Some(boundary) =
            super::queue_edit::drop_boundary(ui, &app.palette, list_top, upcoming.len())
        && ui.input(|i| i.pointer.primary_released())
        && let Some(drag) = super::song_drag::take(ui.ctx())
    {
        app.insert_queue_tracks(drag.tracks, boundary);
    }
}

/// A preview of the next pass, outside the list of editable queue occurrences.
fn repeat_footer(app: &mut App, ui: &mut egui::Ui, last_song: bool) {
    let p = &app.palette;
    let shuffled = app.q.is_shuffled();
    let label = match (shuffled, last_song) {
        (true, true) => "Queue shuffles again after this song",
        (true, false) => "Queue shuffles again",
        (false, _) => "Queue repeats",
    };
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(theme::ROW_LEFT_INSET);
        ui.add(Icon::Repeat.image(p.secondary, 14.0));
        ui.label(
            egui::RichText::new(label)
                .font(theme::medium(12.0))
                .color(p.secondary),
        );
    });
    if shuffled {
        return;
    }
    let track = &app.q.tracks()[app.q.first()];
    ui.horizontal(|ui| {
        ui.set_min_height(theme::ROW_HEIGHT);
        ui.add_space(theme::ROW_LEFT_INSET);
        let (rect, _) =
            ui.allocate_exact_size(egui::Vec2::splat(theme::ART_SIZE), egui::Sense::hover());
        if ui.is_rect_visible(rect) {
            let art = super::art_texture(
                &mut app.images,
                &app.backend,
                ui.ctx(),
                track.thumbnail.as_ref(),
                theme::ART_SIZE,
            );
            widgets::paint_art(ui, p, rect, art, ArtShape::Square);
        }
        ui.vertical(|ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&track.title)
                        .font(theme::medium(theme::ROW_TITLE_PT))
                        .color(p.text),
                )
                .truncate(),
            )
            .on_hover_text(&track.title);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(track.artist_line())
                        .font(theme::regular(12.0))
                        .color(p.secondary),
                )
                .truncate(),
            );
        });
    });
}

fn empty_state(ui: &mut egui::Ui, palette: &theme::Palette) {
    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(40.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, theme::RADIUS, palette.surface);
        Icon::ListMusic.image(palette.secondary, 20.0).paint_at(
            ui,
            egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(20.0)),
        );
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("Queue is empty")
                .font(theme::semibold(theme::ROW_TITLE_PT))
                .color(palette.text),
        );
        ui.label(
            egui::RichText::new("Play a song to get started.")
                .font(theme::regular(13.0))
                .color(palette.secondary),
        );
    });
}

fn next_up(app: &mut App, ui: &mut egui::Ui, upcoming: &[usize]) {
    let list_top = ui.cursor().top();
    let signed_in = app.signed_in();
    let clicked = {
        let App {
            palette,
            images,
            backend,
            stats,
            liked,
            now,
            q,
            radio,
            library,
            ..
        } = app;
        spec_rows(
            ui,
            palette,
            images,
            backend,
            stats,
            liked,
            upcoming.len(),
            upcoming_rows(
                q,
                upcoming,
                now,
                radio.as_ref().map(|r| &r.chosen),
                &library.playlists.items,
                signed_in,
            ),
        )
    };

    crate::ui::queue_edit::drop_target(Scope::Personal, ui, &app.palette, list_top, upcoming.len());
    if let Some(action) = crate::ui::queue_edit::take_action(Scope::Personal, ui.ctx()) {
        app.edit_queue(action);
        return;
    }
    // Forwarded before the click: a menu choice arrives with no row click, and the
    // `None` arm below returns early.
    if let Some(action) = clicked.action {
        app.row_action(action);
    }
    let i = match clicked.click {
        Some(ListClick::Row(i)) => upcoming[i],
        Some(ListClick::Link(route)) => {
            app.navigate(route);
            return;
        }
        None => return,
    };
    // Jumping sets `current`; the `Playing` event's `prefetch_next` follows, same as
    // every other way of moving through the queue. Clicking the row already playing just
    // pauses/resumes it (see `play_index`) — nothing new to show, so the scroll position
    // is left alone rather than jumping to the top under you.
    let already_here = app.q.current() == Some(i);
    app.play_from_queue(i);
    if !already_here {
        app.queue_scroll_reset = true;
    }
}

fn upcoming_rows<'a>(
    queue: &'a crate::queue::PlayQueue,
    upcoming: &'a [usize],
    now: &'a crate::player::NowPlaying,
    chosen: crate::queue::Chosen<'a>,
    playlists: &'a [crate::model::PlaylistRef],
    signed_in: bool,
) -> impl Fn(usize) -> RowSpec<'a> {
    move |row| {
        let index = upcoming[row];
        let t = &queue.tracks()[index];
        let detail = if chosen.is_some_and(|ids| !ids.contains(&t.video_id)) {
            Some("Radio")
        } else {
            t.plays.as_deref()
        };
        queue_row(t, now, playlists, signed_in, Some(index), detail)
    }
}

fn queue_row<'a>(
    t: &'a crate::model::Track,
    now: &crate::player::NowPlaying,
    playlists: &'a [crate::model::PlaylistRef],
    signed_in: bool,
    queue_index: Option<usize>,
    detail: Option<&'a str>,
) -> RowSpec<'a> {
    RowSpec {
        number: None,
        rank: t.rank.as_deref(),
        trend: t.trend,
        title: &t.title,
        source: Some(t.source_name()),
        album_id: t.album_id.as_deref(),
        subtitle: track_subtitle_no_album(t),
        duration: None,
        subtitle_tail: match (t.duration.map(widgets::fmt_duration), detail) {
            (Some(duration), Some(detail)) => {
                Some(format!("{duration}{}{detail}", widgets::FIELD_SEP).into())
            }
            (Some(duration), None) => Some(duration.into()),
            (None, detail) => detail.map(Into::into),
        },
        explicit: t.explicit,
        active: is_active(now, &t.video_id),
        playing: is_active(now, &t.video_id) && !now.paused,
        badge: None,
        // Square: the queue shows the cover, not a cropped 16:9 still.
        shape: ArtShape::Square,
        hide_art: false,
        thumbnail: t.thumbnail.as_ref(),
        menu: Some(widgets::RowMenu {
            track: t,
            playlist_id: None,
            playlists,
            signed_in,
            queue_index,
        }),
        like: t.like,
        // The queue is a list of what happens next, not a place to
        // rate things: a column of thumbs repeated down it is noise.
        // Rating a queued song is one click away on the player bar.
        show_rating: false,
        quiet_like: false,
        add_to: None,
    }
}

#[cfg(all(test, feature = "ui-check"))]
mod ui_check;
