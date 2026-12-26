//! The bar across the top of the content: history, search, settings, account, window buttons.
//!
//! It used to be a full-width titlebar painted at the very top of the window, which is what kept
//! the sidebar from reaching the top edge. It is now a panel claimed *after* the sidebar, so the
//! rail runs the whole left side and this bar starts where the rail ends.
//!
//! It also carries the window buttons (everywhere but macOS, whose traffic lights sit top-left
//! over the sidebar). That is the one place this shell departs from the
//! reference, where the queue panel runs full height and the top bar covers only the content:
//! minimise / maximise / close have to sit at the window's top-right corner and must not move
//! when the queue opens, and letting this bar run to the window's right edge is what keeps them
//! there.

use std::sync::Arc;

use egui::{CornerRadius, Rect, Sense, Ui, vec2};

use crate::app::{App, Route};
use crate::chrome;
use crate::icons::Icon;
use crate::theme;
use crate::widgets::{self, MenuPopup};

/// How wide the search pill is at most, and how small it is allowed to get before the bar is
/// just too narrow to hold everything — the magnifier and a few letters. Only a window at its
/// minimum with the sidebar dragged wide gets near it; above that the gap always wins.
const SEARCH_W: f32 = 360.0;
const MIN_SEARCH_W: f32 = 96.0;

/// The clear space between the search pill and the History clock, kept at every width.
const RIGHT_GAP: f32 = 20.0;

/// Back + Forward and the gaps around them, the fixed part left of the search pill.
const LEFT_W: f32 = 32.0 + 4.0 + 32.0 + 12.0;

pub fn top_bar(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let rect = ui.available_rect_before_wrap();

    // The drag surface goes down first so every control painted after it wins the pointer.
    chrome::drag_surface(ui, rect, app.decorated, "topbar");

    // The right-hand controls go down *first*, so the search can size itself to whatever is left
    // of the bar instead of running under them when the window is dragged narrow.
    let mut right = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    // On macOS the window buttons are the system's traffic lights, at the other end of the
    // window over the sidebar (`chrome::TrafficLights`).
    if !app.decorated && !chrome::NATIVE_WINDOW_BUTTONS {
        let close_clicked = chrome::window_buttons(&mut right, &p);
        if close_clicked {
            app.request_close(ui.ctx());
        }
        right.add_space(10.0);
    }
    let chip = account_chip(app, &mut right);
    account_menu(app, &mut right, &chip);
    right.add_space(2.0);
    // This group lays out right to left: put an available update directly beside the avatar.
    if let Some(release) = &app.update.available {
        let tip = if app.update.refreshing || app.update.install_requested {
            "Checking for the latest release…".to_owned()
        } else if let Some(percent) = app.update.progress {
            format!("Downloading Moosik {} · {percent:.0}%", release.version)
        } else if release.installable() {
            "Update to the latest release and restart".to_owned()
        } else {
            format!("Moosik {} is available", release.version)
        };
        if crate::ui::update::indicator(&mut right, &p, &tip, app.update.progress) {
            app.activate_update();
        }
    }
    if widgets::icon_button(&mut right, &p, Icon::History, 18.0, false)
        .on_hover_text(crate::ui::tips::HISTORY)
        .clicked()
    {
        app.navigate(Route::History);
    }
    // Whatever the right group took, plus a gap so the search never touches it.
    let reserved = (rect.right() - right.min_rect().left()).max(0.0) + RIGHT_GAP;

    let mut bar = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );

    // macOS with the sidebar folded: the traffic lights sit above the rail and reach into this
    // bar, so back and forward start clear of them.
    if app.lights_over_rail() {
        bar.add_space((app.traffic_lights_right() + 14.0 - rect.left()).max(0.0));
    }
    let can_back = app.can_go_back();
    let can_forward = app.can_go_forward();
    let back = history_button(&mut bar, &p, Icon::ChevronLeft, can_back);
    bar.add_space(4.0);
    let forward = history_button(&mut bar, &p, Icon::ChevronRight, can_forward);
    bar.add_space(12.0);
    // The gap wins over the search's comfortable minimum: in a narrow window the pill keeps
    // shrinking rather than running up against the History clock.
    let search_w = (rect.width() - LEFT_W - reserved).clamp(MIN_SEARCH_W, SEARCH_W);
    super::search_box::search_field(app, &mut bar, search_w);

    if back.clicked() && can_back {
        app.back();
    }
    if forward.clicked() && can_forward {
        app.forward();
    }
}

/// Back / Forward, as round buttons on the window colour — dimmed and inert with nowhere to go.
fn history_button(
    ui: &mut Ui,
    palette: &theme::Palette,
    icon: Icon,
    enabled: bool,
) -> egui::Response {
    let d = 32.0;
    let (rect, response) = ui.allocate_exact_size(vec2(d, d), Sense::click());
    if ui.is_rect_visible(rect) {
        let t = if enabled {
            widgets::lit(ui, &response)
        } else {
            0.0
        };
        // No disc: it was painted in the window colour onto a transparent top bar that
        // already shows the window colour, so it drew nothing — and once the shell is
        // translucent it would have drawn an opaque coin floating over the blur.
        let fg = if enabled {
            widgets::mix(palette.secondary, palette.text, t)
        } else {
            palette.dim
        };
        let nudge = if enabled {
            widgets::press_offset(&response)
        } else {
            egui::Vec2::ZERO
        };
        icon.image(fg, 18.0).paint_at(
            ui,
            Rect::from_center_size(rect.center() + nudge, vec2(18.0, 18.0)),
        );
        if enabled && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    response
}

fn account_chip(app: &mut App, ui: &mut Ui) -> egui::Response {
    let connected = app.connected_providers();
    let youtube = connected
        .contains(&crate::model::Provider::YouTubeMusic)
        .then(|| youtube_identity(app))
        .flatten();
    let spotify_connected = connected.contains(&crate::model::Provider::Spotify);
    let spotify = app
        .profile
        .spotify
        .as_ref()
        .filter(|_| spotify_connected)
        .map(|profile| (profile.name.clone(), profile.thumbnail.clone()));
    let identity = if app.settings.preferred_provider == crate::model::Provider::Spotify {
        spotify.as_ref().or(youtube.as_ref())
    } else {
        youtube.as_ref().or(spotify.as_ref())
    };
    let mut accounts = Vec::new();
    if let Some((name, _)) = &youtube {
        accounts.push(format!("YouTube Music: {name}"));
    }
    if spotify_connected {
        accounts.push(spotify.as_ref().map_or_else(
            || "Spotify: Connected".to_owned(),
            |(name, _)| format!("Spotify: {name}"),
        ));
    }
    let tooltip = if accounts.is_empty() {
        "Accounts".to_owned()
    } else {
        accounts.join("\n")
    };
    avatar_circle(
        app,
        ui,
        identity.map(|(name, _)| name.as_str()),
        identity.and_then(|(_, photo)| photo.as_ref()),
        &tooltip,
    )
}

fn youtube_identity(app: &App) -> Option<(String, Option<Arc<str>>)> {
    let crate::auth::AuthState::SignedIn { account } = &app.auth else {
        return None;
    };
    let current = app
        .accounts
        .iter()
        .find(|profile| profile.page_id == app.settings.account_page_id)
        .or_else(|| app.accounts.iter().find(|profile| profile.selected))
        .or(app.accounts.first());
    Some((
        current.map_or_else(|| account.clone(), |profile| profile.name.clone()),
        current.and_then(|profile| profile.thumbnail.clone()),
    ))
}

fn avatar_circle(
    app: &mut App,
    ui: &mut Ui,
    name: Option<&str>,
    thumbnail: Option<&Arc<str>>,
    tooltip: &str,
) -> egui::Response {
    let p = app.palette;
    let photo = thumbnail.and_then(|url| {
        let crate::app::App {
            images, backend, ..
        } = app;
        crate::ui::art_texture(images, backend, ui.ctx(), Some(url), 28.0)
    });
    let d = 28.0;
    let (rect, response) = ui.allocate_exact_size(vec2(d, d), Sense::click());
    if ui.is_rect_visible(rect) {
        let t = widgets::lit(ui, &response);
        match (name, photo) {
            (Some(_), Some(tex)) => {
                widgets::paint_art(ui, &p, rect, Some(tex), widgets::ArtShape::Circle);
            }
            (Some(account), None) => {
                ui.painter().circle_filled(
                    rect.center(),
                    d / 2.0,
                    p.glass(widgets::mix(p.surface_active, p.accent, t)),
                );
                let initial = account
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_default();
                ui.painter().text(
                    rect.center() + widgets::press_offset(&response),
                    egui::Align2::CENTER_CENTER,
                    initial,
                    theme::semibold(13.0),
                    p.text,
                );
            }
            (None, _) => {
                let fg = widgets::mix(p.secondary, p.text, t);
                Icon::CircleUser.image(fg, 20.0).paint_at(
                    ui,
                    Rect::from_center_size(
                        rect.center() + widgets::press_offset(&response),
                        vec2(20.0, 20.0),
                    ),
                );
            }
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    response.on_hover_text(tooltip)
}

fn account_menu_identity(
    app: &mut App,
    ui: &mut Ui,
    name: &str,
    thumbnail: Option<&Arc<str>>,
    selected: bool,
) -> egui::Response {
    let p = app.palette;
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    let mut truncated = false;
    if ui.is_rect_visible(rect) {
        let fg = if p.glow.is_some() {
            widgets::menu_highlight(ui, &p, &response, selected)
        } else {
            let t = widgets::lit(ui, &response);
            let base = if selected {
                widgets::mix(p.surface, p.surface_active, 0.45)
            } else {
                p.surface
            };
            let fill = if response.is_pointer_button_down_on() {
                p.surface_active
            } else {
                widgets::mix(base, p.surface_hover, t)
            };
            if selected || t > 0.001 || response.is_pointer_button_down_on() {
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(theme::RADIUS_SMALL + 2), fill);
            }
            if selected {
                p.text
            } else {
                widgets::mix(p.secondary, p.text, t)
            }
        };
        let nudge = widgets::press_offset(&response);
        let photo_rect = Rect::from_center_size(
            rect.left_center() + vec2(18.0, 0.0) + nudge,
            vec2(24.0, 24.0),
        );
        let (images, backend) = (&mut app.images, &app.backend);
        match thumbnail
            .and_then(|url| crate::ui::art_texture(images, backend, ui.ctx(), Some(url), 24.0))
        {
            Some(tex) => {
                widgets::paint_art(ui, &p, photo_rect, Some(tex), widgets::ArtShape::Circle)
            }
            None => crate::icons::paint_source(ui, photo_rect, "YouTube Music", p.secondary),
        }
        let text_pos = rect.left_center() + vec2(38.0, 0.0) + nudge;
        let reserve = if selected { 32.0 } else { 14.0 };
        let label = widgets::truncate_to(
            ui,
            name,
            theme::medium(13.0),
            (rect.right() - reserve - text_pos.x).max(0.0),
        );
        truncated = label.as_ref() != name;
        crate::emoji::paint_line(ui, text_pos, &label, theme::medium(13.0), fg);
        if selected {
            Icon::Check.image(p.text, 15.0).paint_at(
                ui,
                Rect::from_center_size(rect.right_center() - vec2(16.0, 0.0), vec2(15.0, 15.0)),
            );
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    if truncated {
        response.on_hover_text(name)
    } else {
        response
    }
}

fn account_menu(app: &mut App, ui: &mut Ui, chip: &egui::Response) {
    let palette = app.palette;
    let frame = widgets::menu_frame(ui, &palette);
    let frame_margin = frame.total_margin().sum();
    let screen = ui.ctx().content_rect();
    let width = widgets::MENU_WIDTH.min((screen.width() - 16.0).max(frame_margin.x));
    let content_width = (width - frame_margin.x).max(0.0);
    let max_height = (screen.bottom() - chip.rect.bottom() - 8.0 - frame_margin.y - 8.0).max(0.0);
    let popup = egui::Popup::new(
        ui.id().with("ytm-account-menu"),
        ui.ctx().clone(),
        chip,
        ui.layer_id(),
    )
    .kind(egui::PopupKind::Menu)
    .frame(frame)
    .layout(egui::Layout::top_down_justified(egui::Align::Min))
    .align(egui::RectAlign::BOTTOM_END)
    .width(width)
    .gap(8.0)
    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
    .open_memory(chip.clicked().then_some(egui::SetOpenCommand::Toggle));

    enum Choice {
        Profile,
        Switch(Option<String>),
        Settings,
        Help,
    }
    let connected = app.connected_providers();
    let youtube_connected = connected.contains(&crate::model::Provider::YouTubeMusic);
    let has_profile = !connected.is_empty();
    let mut choice = None;
    popup.show_menu(&palette, |mui| {
        mui.set_width(content_width);
        mui.set_max_height(max_height);
        mui.spacing_mut().item_spacing.y = 2.0;
        egui::ScrollArea::vertical()
            .id_salt("account-menu-scroll")
            .max_height(max_height)
            .min_scrolled_height(0.0)
            .auto_shrink([false, true])
            .animated(false)
            .show(mui, |mui| {
                let p = app.palette;
                if has_profile
                    && widgets::menu_item(mui, &p, Icon::CircleUser, "View profile", None).clicked()
                {
                    choice = Some(Choice::Profile);
                    mui.close();
                }
                if youtube_connected && app.accounts.len() > 1 {
                    let accounts = app.accounts.clone();
                    let current_id = app.settings.account_page_id.clone();
                    let submenu_id = mui.id().with("switch-account");
                    if let Some(page_id) = widgets::sub_menu(
                        mui,
                        &p,
                        Icon::CircleUser,
                        "Switch account",
                        submenu_id,
                        |sui| {
                            sui.spacing_mut().item_spacing.y = 2.0;
                            sui.set_max_height(max_height);
                            egui::ScrollArea::vertical()
                                .id_salt("switch-account-scroll")
                                .max_height(max_height)
                                .min_scrolled_height(0.0)
                                .auto_shrink([false, true])
                                .animated(false)
                                .show(sui, |sui| {
                                    let mut selected = None;
                                    for account in accounts {
                                        let current = current_id == account.page_id;
                                        if account_menu_identity(
                                            app,
                                            sui,
                                            &account.name,
                                            account.thumbnail.as_ref(),
                                            current,
                                        )
                                        .clicked()
                                            && !current
                                        {
                                            selected = Some(account.page_id);
                                            sui.close();
                                        }
                                    }
                                    selected
                                })
                                .inner
                        },
                    ) {
                        choice = Some(Choice::Switch(page_id));
                        mui.close();
                    }
                }
                if widgets::menu_item(mui, &p, Icon::Settings, "Settings", None).clicked() {
                    choice = Some(Choice::Settings);
                    mui.close();
                }
                if widgets::menu_item(mui, &p, Icon::Info, "Keyboard shortcuts", None).clicked() {
                    choice = Some(Choice::Help);
                    mui.close();
                }
            });
    });
    match choice {
        Some(Choice::Profile) => app.navigate(Route::Profile),
        Some(Choice::Switch(page_id)) => {
            let ctx = ui.ctx().clone();
            app.update_settings(&ctx, |s| s.account_page_id = page_id);
            app.forget_account_data();
        }
        Some(Choice::Settings) => app.navigate(Route::Settings),
        Some(Choice::Help) => app.help_open = true,
        None => {}
    }
}
