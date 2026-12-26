//! Settings: a strip of tabs, and under it cards of rows for the open one.
//!
//! Sign-in lives on the Account tab. The primary path is importing cookies from a browser you are
//! already signed into. It is not a convenience: a cookie copied from the DevTools console
//! *cannot* work, because `document.cookie` is specified not to expose `HttpOnly` cookies and the
//! ones that authenticate a YouTube session — `HSID`, `SSID`, `LOGIN_INFO`, `__Secure-1PSID`,
//! `__Secure-3PSID` — are all HttpOnly. Pasting from the console produces a cookie that
//! `ytmapi-rs` accepts and YouTube ignores. The `Cookie` *request header* from the Network tab
//! does carry them, and that is what the Paste cookies window asks for (`ui::paste_cookies`).

use std::time::{Duration, Instant};

use egui::RichText;

use crate::app::App;
use crate::auth::AuthState;
use crate::browser_cookies;
use crate::model::Provider;
use crate::settings::Opacity;
use crate::settings::{HomeSource, MouseAction, Quality, Settings, Theme};
use crate::theme;
use crate::widgets;

mod equalizer;
pub(crate) use equalizer::{EqualizerEditor, sync_equalizer};

/// The tabs of the Settings page, in the order they are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    Appearance,
    Playback,
    Providers,
    Shortcuts,
    System,
    Discord,
    About,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 7] = [
        SettingsTab::Appearance,
        SettingsTab::Playback,
        SettingsTab::Providers,
        SettingsTab::Shortcuts,
        SettingsTab::System,
        SettingsTab::Discord,
        SettingsTab::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::Appearance => "Appearance",
            SettingsTab::Playback => "Playback",
            SettingsTab::Providers => "Providers",
            SettingsTab::Shortcuts => "Shortcuts",
            SettingsTab::System => "System",
            SettingsTab::Discord => "Discord",
            SettingsTab::About => "About",
        }
    }
}

pub fn page(app: &mut App, ui: &mut egui::Ui) {
    // The title scrolls away with the page rather than staying pinned over it.
    crate::ui::page_scroll(app, "settings").show(ui, |ui| {
        let mut column = ui.available_rect_before_wrap();
        let width = column.width().min(COLUMN_MAX_W);
        column.min.x += (column.width() - width) / 2.0;
        column.max.x = column.min.x + width;
        ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
            ui.set_width(width);
            crate::ui::page_title(ui, &app.palette, "Settings");

            ui.horizontal_wrapped(|ui| {
                for tab in SettingsTab::ALL {
                    if widgets::chip(ui, &app.palette, tab.label(), app.settings_tab == tab)
                        .clicked()
                    {
                        app.settings_tab = tab;
                    }
                }
            });
            ui.add_space(20.0);

            match app.settings_tab {
                SettingsTab::Appearance => appearance(app, ui),
                SettingsTab::Playback => playback(app, ui),
                SettingsTab::Providers => providers(app, ui),
                SettingsTab::Shortcuts => shortcuts(app, ui),
                SettingsTab::System => system(app, ui),
                SettingsTab::Discord => discord(app, ui),
                SettingsTab::About => about(app, ui),
            }
            ui.add_space(16.0);
        });
    });
}

fn providers(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        for provider in Provider::ALL {
            if widgets::chip(
                ui,
                &app.palette,
                provider.name(),
                app.settings_provider == provider,
            )
            .clicked()
            {
                app.settings_provider = provider;
            }
        }
    });
    ui.add_space(20.0);
    let available = app.available_providers();
    if available.len() > 1 {
        let p = app.palette;
        let mut preferred = if available.contains(&app.settings.preferred_provider) {
            app.settings.preferred_provider
        } else {
            available[0]
        };
        let mut changed = false;
        widgets::setting_group(ui, &p, None, |ui, g| {
            g.wide_row(
                ui,
                "Preferred source",
                "Priority for combined lists and matching items.",
                |ui| {
                    for &provider in &available {
                        if widgets::chip(ui, &p, provider.name(), preferred == provider).clicked() {
                            preferred = provider;
                            changed = true;
                        }
                    }
                },
            );
        });
        if changed {
            let ctx = ui.ctx().clone();
            app.update_settings(&ctx, |s| s.preferred_provider = preferred);
        }
    }
    match app.settings_provider {
        Provider::YouTubeMusic => account(app, ui),
        Provider::Spotify => spotify(app, ui),
        Provider::Local => library(app, ui),
    }
}

fn shortcuts(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let mut back = app.settings.mouse_back_button;
    let mut forward = app.settings.mouse_forward_button;
    widgets::setting_group(ui, &p, Some("Mouse side buttons"), |ui, g| {
        for (title, action) in [("Back button", &mut back), ("Forward button", &mut forward)] {
            g.row(ui, title, "", |ui| {
                for (choice, label) in [
                    (MouseAction::Unbound, "Unbound"),
                    (MouseAction::Forward, "Forward"),
                    (MouseAction::Back, "Back"),
                ] {
                    if widgets::chip(ui, &p, label, *action == choice).clicked() {
                        *action = choice;
                    }
                }
            });
        }
    });
    if back != app.settings.mouse_back_button || forward != app.settings.mouse_forward_button {
        app.update_settings(ui.ctx(), |s| {
            s.mouse_back_button = back;
            s.mouse_forward_button = forward;
        });
    }

    let mut open_help = false;
    widgets::setting_group(ui, &p, Some("Help"), |ui, g| {
        g.row(
            ui,
            "Keyboard shortcuts",
            "Every key Moosik answers to.",
            |ui| open_help = widgets::outline_button(ui, &p, "Show").clicked(),
        );
    });
    if open_help {
        app.help_open = true;
    }
}

fn about(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let (mut check_now, mut show) = (false, false);
    let (title, detail) = match &app.update.available {
        Some(release) => (
            format!("Moosik {} is available", release.version),
            format!("You have {}.", crate::update::current_version()),
        ),
        None if app.update.checking => (
            "Checking for updates…".to_owned(),
            "Asking GitHub for the latest release.".to_owned(),
        ),
        None if app.update.not_published => (
            "Updates aren’t published yet".to_owned(),
            "Check back when the first Moosik update is ready.".to_owned(),
        ),
        None if app.update.error.is_some() => (
            "Couldn’t check for updates".to_owned(),
            "Please try again later.".to_owned(),
        ),
        None if app.update.up_to_date => (
            "Moosik is up to date".to_owned(),
            format!(
                "No newer Moosik release than {} is available.",
                env!("CARGO_PKG_VERSION")
            ),
        ),
        None => (
            "Latest version".to_owned(),
            "Asks GitHub for the latest release.".to_owned(),
        ),
    };
    widgets::setting_group(ui, &p, Some("Updates"), |ui, g| {
        g.row(ui, &title, &detail, |ui| {
            if app.update.available.is_some() {
                show = widgets::outline_button(ui, &p, "Update").clicked();
            } else if !app.update.checking {
                check_now = widgets::outline_button(ui, &p, "Check now").clicked();
            }
        });
    });
    if check_now {
        app.check_for_update(true);
    }
    if show {
        app.activate_update();
    }

    let mut share = app.settings.share_listening_minutes;
    widgets::setting_group(ui, &p, Some("Privacy"), |ui, g| {
        toggle_row(
            g,
            ui,
            &p,
            "share-listening-minutes",
            "Share listening time",
            "Moosik counts active devices daily. Turn this on to also share listening minutes.",
            &mut share,
        );
    });
    if share != app.settings.share_listening_minutes {
        app.update_settings(ui.ctx(), |s| s.share_listening_minutes = share);
    }

    if app.logo.is_none() {
        app.logo = crate::logo_texture(ui.ctx());
    }
    let logo = app.logo.clone();
    widgets::setting_group(ui, &p, Some("About"), |ui, g| {
        // An open-source app's own about-ish footer: icon, name, version, licence.
        g.free(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(logo) = &logo {
                    ui.add(egui::Image::new((logo.id(), egui::Vec2::splat(32.0))));
                    ui.add_space(8.0);
                }
                ui.vertical(|ui| {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("Moosik")
                            .font(theme::semibold(14.0))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(format!("v{} · GPL-3.0-or-later", env!("CARGO_PKG_VERSION")))
                            .font(theme::regular(11.0))
                            .color(p.dim),
                    );
                    ui.add_space(4.0);
                    if widgets::outline_button(ui, &p, "Release notes on GitHub").clicked() {
                        crate::open_url(crate::update::RELEASES);
                    }
                });
            });
        });
    });
}

/// Why the last sign-in attempt failed, shown wherever the user is.
fn sign_in_error(app: &App, ui: &mut egui::Ui) {
    let Some(msg) = &app.sign_in_error else {
        return;
    };
    ui.label(
        RichText::new(msg)
            .font(theme::regular(12.0))
            .color(app.palette.danger),
    );
    ui.add_space(10.0);
}

/// What needs saying under the Scheme row: the painting theme's warnings, a chosen theme that
/// is gone, the built-in stand-in when the folder has nothing of this mode, and files that
/// failed to read.
fn theme_notes(app: &App, ui: &mut egui::Ui, dark: bool) {
    let themes = &app.custom_themes;
    let mode = if dark { "dark" } else { "light" };
    let chosen = if dark {
        &app.settings.dark_theme
    } else {
        &app.settings.light_theme
    };
    match app.settings.painting_theme(dark, themes) {
        Some(t) => {
            if t.name != *chosen {
                problem(
                    app,
                    ui,
                    &format!("“{chosen}” is missing, using “{}”.", t.name),
                );
            }
            for warning in &t.warnings {
                note(app, ui, warning);
            }
        }
        None => problem(
            app,
            ui,
            &format!("No {mode} themes in the folder, using Classic."),
        ),
    }
    for (file, error) in &themes.errors {
        problem(app, ui, &format!("{file}: {error}"));
    }
}

/// A [`note`] that reports something wrong.
fn problem(app: &App, ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::regular(11.0))
            .color(app.palette.danger),
    );
}

fn note(app: &App, ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::regular(11.0))
            .color(app.palette.dim),
    );
}

/// How wide the settings column gets. Past this the switches, right-aligned, drifted a window's
/// width away from the words that name them.
const COLUMN_MAX_W: f32 = 1040.0;

/// A titled row with a persisted on/off switch.
fn toggle_row(
    g: &mut widgets::Group,
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    id: &'static str,
    title: &str,
    detail: &str,
    value: &mut bool,
) {
    g.row(ui, title, detail, |ui| {
        widgets::toggle(ui, palette, ui.id().with(id), value);
    });
}

fn appearance(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    app_icon_picker(app, ui);
    home_settings(app, ui);

    let mut theme_choice = app.settings.theme;
    // The mode on screen decides which themes are offered: a theme file says whether it is
    // dark or light, and picking one sets the theme for that mode only, so switching modes
    // (or following the desktop) swaps between two remembered choices.
    let dark = app.palette.dark;
    let mut dark_choice = app.settings.dark_theme.clone();
    let mut light_choice = app.settings.light_theme.clone();
    let offered: Vec<&crate::theme::custom::CustomTheme> = app
        .custom_themes
        .themes
        .iter()
        .filter(|t| t.dark == dark)
        .collect();
    let options: Vec<(egui::Color32, &str)> = offered
        .iter()
        .map(|t| (t.palette().accent, t.name.as_str()))
        .collect();
    let painting = app.settings.painting_theme(dark, &app.custom_themes);
    let (current_swatch, current_label) = match painting {
        Some(t) => (t.palette().accent, t.name.as_str()),
        None => (app.palette.accent, "Classic (built-in)"),
    };
    let mut theme_picker = widgets::DropdownResult::default();

    widgets::setting_group(ui, &p, Some("Colours"), |ui, g| {
        // Chips are laid out right to left, so the last option goes in first.
        g.row(
            ui,
            "Mode",
            "Follow the desktop, or stay dark or light.",
            |ui| {
                for option in Theme::ALL.into_iter().rev() {
                    if widgets::chip(ui, &p, option.label(), theme_choice == option).clicked() {
                        theme_choice = option;
                    }
                }
            },
        );
        g.row(ui, "Theme", "Hover to preview; click to keep.", |ui| {
            theme_picker = widgets::dropdown(
                ui,
                &p,
                ui.id().with("scheme-dropdown"),
                current_swatch,
                current_label,
                &options,
            );
            if let Some(i) = theme_picker.selected {
                let name = offered[i].name.clone();
                if dark {
                    dark_choice = name;
                } else {
                    light_choice = name;
                }
            }
        });
        g.row(
            ui,
            "Your own themes",
            "Drop a theme file in the folder and it appears above.",
            |ui| {
                if widgets::outline_button(ui, &p, "Open folder").clicked() {
                    match crate::theme::custom::dir() {
                        Some(dir) => {
                            if let Err(e) = std::fs::create_dir_all(&dir) {
                                tracing::warn!(%e, "could not create the themes folder");
                            }
                            crate::open_url(&dir.to_string_lossy());
                        }
                        None => tracing::warn!("no config directory for the themes folder"),
                    }
                }
            },
        );
    });
    theme_notes(app, ui, dark);

    let mut adaptive_art_color = app.settings.adaptive_art_color;
    let mut sheer = app.settings.opacity.sheer();
    let mut blur = app.settings.blur;
    let mut card_outline = app.settings.card_outline;
    let mut scroll_fades = app.settings.scroll_fades;
    widgets::setting_group(ui, &p, Some("Window"), |ui, g| {
        // A slider, not chips: transparency is a continuum, and four names only ever made
        // the setting look like a choice of four windows.
        let decorated = app.decorated;
        let percent = format!("{:.0}%", sheer / Opacity::MAX * 100.0);
        g.row(
            ui,
            "Transparency",
            if decorated {
                "Not available with `--decorated`."
            } else {
                "How much of the desktop shows through."
            },
            |ui| {
                // `--decorated` gives the window back to the OS, which paints its own opaque
                // background — the slider would do nothing, so it is dimmed and inert rather
                // than silently pretending.
                ui.add_enabled_ui(!decorated, |ui| {
                    // The number the slider only implies, in a fixed slot at the row's right
                    // edge so the changing digits move nothing: a percentage of the
                    // slider's whole range, which reaches past the old maximum — not of the
                    // composite alpha.
                    ui.allocate_ui_with_layout(
                        egui::vec2(34.0, 20.0),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.label(
                                RichText::new(&percent)
                                    .font(theme::regular(12.0))
                                    .color(p.text),
                            );
                        },
                    );
                    ui.add_space(4.0);
                    widgets::slider(ui, &p, &mut sheer, 0.0..=Opacity::MAX, 150.0);
                });
            },
        );

        let blur_available = app.blur.available();
        let blur_useful = sheer > 0.0;
        g.row(
            ui,
            "Background blur",
            if !blur_available {
                if cfg!(target_os = "windows") {
                    "Needs Windows 11 22H2 or later."
                } else {
                    "Your compositor doesn't support it."
                }
            } else if !blur_useful {
                "Turn up transparency to use it."
            } else {
                "Blurs the desktop behind the window."
            },
            |ui| {
                // Dimmed and inert rather than clickable-but-pointless when there is
                // nothing to turn on — no compositor support, or nothing set to show
                // through it yet.
                widgets::toggle_enabled(
                    ui,
                    &p,
                    ui.id().with("setting-blur"),
                    &mut blur,
                    blur_available && blur_useful,
                );
            },
        );
        toggle_row(
            g,
            ui,
            &p,
            "setting-card-outline",
            "Card outlines",
            "A thin edge around each panel.",
            &mut card_outline,
        );
        toggle_row(
            g,
            ui,
            &p,
            "setting-scroll-fades",
            "Scroll fades",
            "Fades lists out at their edges. Recommended with transparency.",
            &mut scroll_fades,
        );
        toggle_row(
            g,
            ui,
            &p,
            "setting-adaptive-art-color",
            "Adaptive header colour",
            if p.glow.is_some() {
                "Matches the background glow and page headers to the cover."
            } else {
                "Tints album and playlist headers to match the cover."
            },
            &mut adaptive_art_color,
        );
    });

    // Resolve the hovered theme before mutating Settings, while `offered` still borrows the
    // loaded theme list. The palette itself is a copy and never becomes a saved choice.
    let preview_palette = if theme_picker.open {
        theme_picker
            .preview
            .and_then(|i| offered.get(i))
            .map(|theme| {
                theme
                    .palette()
                    .with_opacity(Opacity::new(sheer))
                    .with_card_outline(card_outline)
            })
    } else {
        None
    };
    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| {
        s.opacity = Opacity::new(sheer);
        s.blur = blur;
        s.theme = theme_choice;
        s.dark_theme = dark_choice;
        s.light_theme = light_choice;
        s.adaptive_art_color = adaptive_art_color;
        s.card_outline = card_outline;
        s.scroll_fades = scroll_fades;
    });

    // A hovered choice repaints the actual shell while the menu stays open. The saved choice
    // only changes on click; closing the menu restores it. Keep the last preview through the
    // few pixels between rows so the shell does not flash back while moving down the list.
    let palette = if let Some(palette) = preview_palette {
        Some(palette)
    } else if theme_picker.open {
        None
    } else {
        Some(app.settings.palette(&ctx, &app.custom_themes))
    };
    if let Some(palette) = palette
        && app.palette != palette
    {
        app.palette = palette;
        theme::apply(&ctx, &palette);
        ctx.request_repaint();
    }
}

fn playback(app: &mut App, ui: &mut egui::Ui) {
    equalizer::show(app, ui);
    let p = app.palette;
    let mut keep_order = app.settings.queue_click_keeps_order;
    let mut youtube_autoplay = app.settings.autoplay;
    let mut spotify_autoplay = app.settings.spotify_autoplay;
    let mut double_click = app.settings.double_click_to_play;
    let mut fullscreen_lyrics = app.settings.fullscreen_lyrics;

    widgets::setting_group(ui, &p, Some("Player"), |ui, g| {
        toggle_row(
            g,
            ui,
            &p,
            "setting-double-click",
            "Double-click to play",
            "One click selects, two clicks play.",
            &mut double_click,
        );
        toggle_row(
            g,
            ui,
            &p,
            "setting-fullscreen-lyrics",
            "Lyrics in fullscreen",
            "Shows lyrics beside the cover when available.",
            &mut fullscreen_lyrics,
        );
    });

    widgets::setting_group(ui, &p, Some("Queue"), |ui, g| {
        toggle_row(
            g,
            ui,
            &p,
            "setting-autoplay",
            "YouTube Music Autoplay",
            "Plays similar songs after your YouTube Music queue.",
            &mut youtube_autoplay,
        );
        toggle_row(
            g,
            ui,
            &p,
            "setting-spotify-autoplay",
            "Spotify Autoplay",
            "Plays similar songs after your Spotify queue.",
            &mut spotify_autoplay,
        );
        toggle_row(
            g,
            ui,
            &p,
            "setting-queue-keep-order",
            "Keep the songs you jump over",
            "Playing a song further down Up next plays it now and keeps the songs before it.",
            &mut keep_order,
        );
    });

    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| {
        s.queue_click_keeps_order = keep_order;
        s.autoplay = youtube_autoplay;
        s.spotify_autoplay = spotify_autoplay;
        s.double_click_to_play = double_click;
        s.fullscreen_lyrics = fullscreen_lyrics;
    });
}

fn library(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let mut playlist_sort = app.settings.playlist_default_sort;

    widgets::setting_group(ui, &p, Some("Songs and playlists"), |ui, g| {
        g.wide_row(
            ui,
            "Playlist order",
            "How playlists are ordered when you open them. The sort button on a playlist still changes it for that visit.",
            |ui| {
                for option in crate::app::PlaylistSort::DATED {
                    let label = match option {
                        crate::app::PlaylistSort::Default => "As saved",
                        other => other.label(),
                    };
                    if widgets::chip(ui, &p, label, playlist_sort == option).clicked() {
                        playlist_sort = option;
                    }
                }
            },
        );
    });

    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| {
        s.playlist_default_sort = playlist_sort;
    });

    local_music(app, ui);
}

/// Folders scanned for local audio files (mp3, wav, flac, and more), shown in the Library's
/// Local tab. Adding or removing a folder here is what triggers the rescan — see
/// `App::update_settings`'s own diff branch for `local_folders`.
fn local_music(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let mut folders = app.settings.local_folders.clone();
    let mut removed = None;
    let mut add = false;
    widgets::setting_group(ui, &p, Some("Local files"), |ui, g| {
        for (i, folder) in folders.iter().enumerate() {
            g.row(ui, folder, "", |ui| {
                if widgets::icon_button(ui, &p, crate::icons::Icon::X, 12.0, false).clicked() {
                    removed = Some(i);
                }
            });
        }
        g.row(
            ui,
            "Add a folder",
            "Folders to scan for music. They show up in Library → Local.",
            |ui| {
                add = widgets::outline_button(ui, &p, "Add folder").clicked();
            },
        );
    });
    if let Some(i) = removed {
        folders.remove(i);
    }
    if add && let Some(dir) = rfd::FileDialog::new().pick_folder() {
        let path = dir.to_string_lossy().into_owned();
        if !folders.contains(&path) {
            folders.push(path);
        }
    }

    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| {
        s.local_folders = folders;
    });
}

fn system(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;

    // Every platform this ships to has a mechanism — an XDG autostart entry on Linux, a
    // LaunchAgent on macOS, the per-user `Run` key on Windows (`autostart`'s own doc comment) —
    // so the row exists wherever one does, and nowhere else.
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    let mut start_on_boot = app.settings.start_on_boot;
    let mut hide_tray = app.settings.hide_tray_on_close;
    // Wayland has no way to hide a window and show it again from code — only a real minimize,
    // and only in the hide direction (`app::hide_command`'s own doc comment has the specifics)
    // — so the promise made here has to be the one Wayland can actually keep, or the toggle
    // reads as broken the first time someone clicks the tray's Show and nothing happens.
    let hide_tray_detail = if crate::app::is_wayland() {
        "Closing minimises instead of quitting. Quit from the tray."
    } else {
        "Closing hides to the tray instead of quitting."
    };
    widgets::setting_group(ui, &p, Some("Desktop"), |ui, g| {
        // Not inside a Flatpak: its autostart entry would land in the sandbox's own config
        // folder, where nothing reads it.
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        if !crate::flatpak::sandboxed() {
            toggle_row(
                g,
                ui,
                &p,
                "setting-start-on-boot",
                "Launch on startup",
                "Opens Moosik when you log in.",
                &mut start_on_boot,
            );
        }
        toggle_row(
            g,
            ui,
            &p,
            "setting-hide-tray",
            "Close to tray",
            hide_tray_detail,
            &mut hide_tray,
        );
    });

    #[cfg(target_os = "macos")]
    mac_media_fallback(app, ui);

    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| {
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        {
            s.start_on_boot = start_on_boot;
        }
        s.hide_tray_on_close = hide_tray;
    });
}

const SETTINGS_INPUT_HEIGHT: f32 = 32.0;

fn settings_input_pill(
    p: &theme::Palette,
    rect: egui::Rect,
    hover: f32,
    focused: bool,
    invalid: bool,
) -> egui::epaint::RectShape {
    egui::epaint::RectShape::new(
        rect,
        egui::CornerRadius::same(16),
        p.glass(widgets::mix(p.surface, p.surface_hover, hover)),
        egui::Stroke::new(
            1.0,
            if invalid {
                p.danger
            } else if focused {
                p.text
            } else {
                p.outline
            },
        ),
        egui::StrokeKind::Inside,
    )
}

fn discord(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let mut presence = app.settings.discord_rich_presence;
    let mut hosting = app.settings.discord_host_listen_along;
    let mut name = app.settings.session_name.clone();
    let mut leave = false;
    widgets::setting_group(ui, &p, None, |ui, g| {
        toggle_row(
            g,
            ui,
            &p,
            "setting-discord",
            "Discord Rich Presence",
            "Show your current song on your Discord profile.",
            &mut presence,
        );
        toggle_row(
            g,
            ui,
            &p,
            "host-listen-along",
            "Host Listen along",
            "Let friends join your playback when Rich Presence is on.",
            &mut hosting,
        );
        g.row(
            ui,
            "Session name",
            "Shown with your Discord picture in the listening session.",
            |ui| {
                let available = ui.available_width();
                let width = if available < 600.0 { available } else { 232.0 };
                let background = ui.painter().add(egui::Shape::Noop);
                let field = ui.add(
                    egui::TextEdit::singleline(&mut name)
                        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 0)))
                        .font(theme::semibold(13.0))
                        .text_color(p.text)
                        .hint_text(
                            RichText::new("Discord display name").font(theme::semibold(13.0)),
                        )
                        .char_limit(32)
                        .min_size(egui::vec2(0.0, SETTINGS_INPUT_HEIGHT))
                        .vertical_align(egui::Align::Center)
                        .desired_width(width),
                );
                ui.painter().set(
                    background,
                    settings_input_pill(
                        &p,
                        field.rect,
                        widgets::lit(ui, &field),
                        field.has_focus(),
                        false,
                    ),
                );
            },
        );
        if app.following() {
            g.row(
                ui,
                "Listening along",
                "Following the host’s playback.",
                |ui| {
                    leave = widgets::outline_button(ui, &p, "Leave").clicked();
                },
            );
        }
    });
    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| {
        s.discord_rich_presence = presence;
        s.discord_host_listen_along = hosting;
        s.session_name = name;
    });
    if leave {
        app.leave_room();
    }
}

#[cfg(target_os = "macos")]
fn mac_media_fallback(app: &mut App, ui: &mut egui::Ui) {
    use crate::media_fallback::Status;
    let p = app.palette;
    let state = &mut app.media_fallback;
    state.refresh(ui.ctx());
    let mut enabled = matches!(state.status, Some(Status::On | Status::Approval));
    let before = enabled;
    let mut open_settings = false;
    widgets::setting_group(ui, &p, Some("Media keys"), |ui, g| {
        g.row(
            ui,
            "Use Moosik instead of Apple Music",
            "Resumes Moosik when your Mac tries to open Apple Music.",
            |ui| {
                widgets::toggle_enabled(
                    ui,
                    &p,
                    ui.id().with("media-fallback"),
                    &mut enabled,
                    !state.busy()
                        && matches!(
                            state.status,
                            Some(Status::Off | Status::On | Status::Approval)
                        ),
                );
            },
        );
        g.free(ui, |ui| {
            ui.label(RichText::new("Works even when Moosik is closed. Other apps keep their media controls. Turn off to open Apple Music manually.")
                .font(theme::regular(11.0)).color(p.dim));
            if state.status == Some(Status::Approval) {
                ui.add_space(8.0);
                ui.label(RichText::new("Allow Moosik’s background activity in System Settings to finish enabling.")
                    .font(theme::regular(11.0)).color(p.secondary));
                ui.add_space(8.0);
                open_settings = widgets::outline_button(ui, &p, "Open System Settings").clicked();
            }
            if let Some(error) = &state.error {
                ui.add_space(8.0);
                ui.label(RichText::new(error).font(theme::regular(11.0)).color(p.secondary));
            }
        });
    });
    if enabled != before {
        state.start(ui.ctx(), if enabled { "--enable" } else { "--disable" });
    } else if open_settings {
        state.start(ui.ctx(), "--settings");
    }
}

fn account(app: &mut App, ui: &mut egui::Ui) {
    sign_in_error(app, ui);
    match &app.auth {
        AuthState::SignedIn { .. } => signed_in(app, ui),
        AuthState::Checking => {
            ui.label(
                RichText::new("Checking your saved session…")
                    .font(theme::regular(13.0))
                    .color(app.palette.secondary),
            );
        }
        _ => sign_in(app, ui),
    }
    youtube_playback(app, ui);
    youtube_cache(app, ui);
}

fn youtube_playback(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let mut quality = app.settings.quality;
    let mut normalise = app.settings.normalise_volume;
    let mut scrobble = app.settings.scrobble;
    let mut search_sync = app.settings.youtube_search_sync;

    widgets::setting_group(ui, &p, Some("Playback"), |ui, g| {
        g.wide_row(ui, "Audio quality", quality.detail(), |ui| {
            for option in Quality::ALL {
                if widgets::chip(ui, &p, option.label(), quality == option).clicked() {
                    quality = option;
                }
            }
        });
        toggle_row(
            g,
            ui,
            &p,
            "setting-normalise",
            "Audio normaliser",
            "Keeps the volume consistent between tracks.",
            &mut normalise,
        );
        toggle_row(
            g,
            ui,
            &p,
            "setting-scrobble",
            "Save listening history",
            "Adds what you play to your YouTube history.",
            &mut scrobble,
        );
        toggle_row(
            g,
            ui,
            &p,
            "setting-youtube-search-sync",
            "Sync recent searches",
            "Shares the words you search for with your YouTube Music account. When off, Moosik searches signed out.",
            &mut search_sync,
        );
    });

    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| {
        s.quality = quality;
        s.normalise_volume = normalise;
        s.scrobble = scrobble;
        s.youtube_search_sync = search_sync;
    });
}

fn home_settings(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let mut strict = app.settings.home_strict_order;
    let mut open_order = false;
    let available = app.available_providers();
    widgets::setting_group(ui, &p, Some("Home"), |ui, g| {
        g.row(
            ui,
            "Customize Home",
            if available.len() > 1 {
                "Choose sources, priority and section order."
            } else {
                "Choose which sections come first on Home."
            },
            |ui| {
                open_order = widgets::outline_button(ui, &p, "Customize").clicked();
            },
        );
        if available.contains(&Provider::YouTubeMusic)
            && matches!(
                app.effective_home_source(),
                HomeSource::Combined | HomeSource::YouTubeMusic
            )
        {
            toggle_row(
                g,
                ui,
                &p,
                "setting-home-strict",
                "Strict YouTube Music order",
                "Waits for more YouTube Music sections before showing Home.",
                &mut strict,
            );
        }
    });
    if open_order {
        super::home_order::open(app);
    }
    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| s.home_strict_order = strict);
}

const CACHE_LIMIT_DEBOUNCE: Duration = Duration::from_secs(10);

fn cache_limit_draft_id(provider: Provider) -> egui::Id {
    egui::Id::new(("cache-limit-draft", provider))
}

#[derive(Clone)]
struct CacheLimitDraft {
    text: String,
    applied: u64,
    error: Option<String>,
    pending: Option<(u64, Instant)>,
}

impl CacheLimitDraft {
    fn new(limit: u64) -> Self {
        Self {
            text: limit.to_string(),
            applied: limit,
            error: None,
            pending: None,
        }
    }

    fn edit(&mut self, range: &std::ops::RangeInclusive<u64>, now: Instant) {
        if let Some(value) = self
            .text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|value| range.contains(value))
        {
            self.error = None;
            self.pending = (value != self.applied).then_some((value, now + CACHE_LIMIT_DEBOUNCE));
        } else {
            self.pending = None;
            self.error = Some(format!(
                "Enter a whole number from {} to {} MiB.",
                range.start(),
                range.end()
            ));
        }
    }

    fn apply_if_due(&mut self, now: Instant) -> Option<u64> {
        let (value, deadline) = self.pending?;
        if now < deadline {
            return None;
        }
        self.pending = None;
        self.applied = value;
        Some(value)
    }
}

pub(crate) fn apply_pending_cache_limits(app: &mut App, ctx: &egui::Context) {
    if let Some(change) = pending_cache_limit_change(ctx, &app.settings, Instant::now()) {
        app.update_settings(ctx, change);
    }
}

fn pending_cache_limit_change(
    ctx: &egui::Context,
    settings: &Settings,
    now: Instant,
) -> Option<impl FnOnce(&mut Settings) + use<>> {
    let ready = |provider: Provider, enabled: bool, applied: u64| {
        let id = cache_limit_draft_id(provider);
        let mut draft = ctx.data(|data| data.get_temp::<CacheLimitDraft>(id))?;
        let (_, deadline) = draft.pending?;
        if !enabled || draft.applied != applied {
            ctx.data_mut(|data| data.insert_temp(id, CacheLimitDraft::new(applied)));
            return None;
        }
        if let Some(value) = draft.apply_if_due(now) {
            ctx.data_mut(|data| data.insert_temp(id, draft));
            Some(value)
        } else {
            ctx.request_repaint_after(deadline.saturating_duration_since(now));
            None
        }
    };
    let youtube = ready(
        Provider::YouTubeMusic,
        settings.youtube_cache_enabled,
        settings.youtube_cache_limit_mb,
    );
    let spotify = ready(
        Provider::Spotify,
        settings.spotify_cache_enabled,
        settings.spotify_cache_limit_mb,
    );
    (youtube.is_some() || spotify.is_some()).then_some(move |settings: &mut Settings| {
        if let Some(limit) = youtube {
            settings.youtube_cache_limit_mb = limit;
        }
        if let Some(limit) = spotify {
            settings.spotify_cache_limit_mb = limit;
        }
    })
}

fn cache_limit(
    g: &mut widgets::Group,
    ui: &mut egui::Ui,
    p: &theme::Palette,
    enabled: bool,
    limit: &mut u64,
    provider: Provider,
) {
    use crate::settings::{
        SPOTIFY_CACHE_MAX_MIB, SPOTIFY_CACHE_MIN_MIB, YOUTUBE_CACHE_MAX_MIB, YOUTUBE_CACHE_MIN_MIB,
    };
    let (options, range): (&[u64], _) = match provider {
        Provider::YouTubeMusic => (
            &[16, 32, 64, 128],
            YOUTUBE_CACHE_MIN_MIB..=YOUTUBE_CACHE_MAX_MIB,
        ),
        Provider::Spotify => (
            &[128, 512, 1024, 2048],
            SPOTIFY_CACHE_MIN_MIB..=SPOTIFY_CACHE_MAX_MIB,
        ),
        Provider::Local => return,
    };
    let draft_id = cache_limit_draft_id(provider);
    let editor_id = draft_id.with("input");
    let mut draft = ui
        .data_mut(|data| data.get_temp::<CacheLimitDraft>(draft_id))
        .unwrap_or_else(|| CacheLimitDraft::new(*limit));
    if draft.applied != *limit {
        draft = CacheLimitDraft::new(*limit);
    }
    g.wide_row(
        ui,
        "Cache size",
        "Maximum space used for song audio.",
        |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                for &size in options {
                    if widgets::chip(ui, p, &format!("{size} MiB"), *limit == size).clicked() {
                        *limit = size;
                        draft = CacheLimitDraft::new(size);
                    }
                }
                let (rect, field) = ui.allocate_exact_size(
                    egui::vec2(132.0, SETTINGS_INPUT_HEIGHT),
                    egui::Sense::click(),
                );
                let focused = ui.memory(|memory| memory.has_focus(editor_id));
                let t = widgets::lit(ui, &field);
                ui.painter().add(settings_input_pill(
                    p,
                    rect,
                    t,
                    focused,
                    draft.error.is_some(),
                ));
                let unit_font = theme::semibold(13.0);
                let unit_width = widgets::text_width(ui, "MiB", &unit_font);
                let inner = egui::Rect::from_min_max(
                    rect.min + egui::vec2(14.0, 0.0),
                    rect.max - egui::vec2(14.0 + unit_width + 8.0, 0.0),
                );
                let mut field_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(inner)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                let response = field_ui.add(
                    egui::TextEdit::singleline(&mut draft.text)
                        .id(editor_id)
                        .frame(egui::Frame::NONE)
                        .margin(egui::Margin::ZERO)
                        .font(theme::semibold(13.0))
                        .text_color(p.text)
                        .hint_text("Custom")
                        .desired_width(inner.width())
                        .char_limit(20),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, enabled, "Custom limit")
                });
                if field.clicked() {
                    response.request_focus();
                }
                if field.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                }
                ui.painter().text(
                    rect.right_center() - egui::vec2(14.0, 0.0),
                    egui::Align2::RIGHT_CENTER,
                    "MiB",
                    unit_font,
                    p.secondary,
                );
                if response.changed() {
                    draft.edit(&range, Instant::now());
                    if draft.pending.is_some() {
                        ui.ctx().request_repaint_after(CACHE_LIMIT_DEBOUNCE);
                    }
                }
                response.on_hover_text(format!(
                    "Custom limit: {} to {} MiB. Saves automatically.",
                    range.start(),
                    range.end()
                ));
            });
        },
    );
    if let Some(error) = &draft.error {
        g.free(ui, |ui| {
            ui.label(
                RichText::new(error)
                    .font(theme::regular(12.0))
                    .color(p.danger),
            );
        });
    }
    ui.data_mut(|data| data.insert_temp(draft_id, draft));
}

fn youtube_cache(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let mut enabled = app.settings.youtube_cache_enabled;
    let mut limit = app.settings.youtube_cache_limit_mb;
    widgets::setting_group(ui, &p, Some("Song cache"), |ui, g| {
        toggle_row(
            g,
            ui,
            &p,
            "youtube-song-cache",
            "Buffer songs",
            "Keeps streamed audio in memory while listening.",
            &mut enabled,
        );
        cache_limit(g, ui, &p, enabled, &mut limit, Provider::YouTubeMusic);
    });
    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| {
        s.youtube_cache_enabled = enabled;
        s.youtube_cache_limit_mb = limit;
    });
}

fn spotify(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let signed_in = crate::spotify::is_signed_in();
    let mut clicked = false;
    let mut disconnect = false;
    widgets::setting_group(ui, &p, Some("Account"), |ui, g| {
        g.free(ui, |ui| {
            ui.label(
                RichText::new("Spotify Premium recommended")
                    .font(theme::medium(13.0))
                    .color(p.text),
            );
            for text in [
                "Use an active Spotify Premium subscription to support Spotify and music rights holders. Premium does not guarantee playback or make this integration Spotify-approved.",
                "Moosik is an unofficial client. You are responsible for following Spotify’s terms and for how you use your account. Spotify may suspend or terminate accounts that violate its rules. Use this integration at your own risk.",
            ] {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(text)
                            .font(theme::regular(12.0))
                            .color(p.secondary),
                    )
                    .wrap(),
                );
            }
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                for (label, url) in [
                    ("Spotify Premium", "https://www.spotify.com/premium/"),
                    ("Spotify terms", "https://www.spotify.com/legal/end-user-agreement/"),
                    ("User guidelines", "https://www.spotify.com/legal/user-guidelines/"),
                ] {
                    if widgets::outline_button(ui, &p, label).clicked() {
                        crate::open_url(url);
                    }
                }
            });
        });
        g.wide_row(
            ui,
            "Spotify account",
            if signed_in {
                "Saved account. Search Spotify or browse your library."
            } else {
                "Sign in to search and play Spotify."
            },
            |ui| {
                ui.add_enabled_ui(!app.spotify_signing_in, |ui| {
                    clicked = widgets::outline_button(
                        ui,
                        &p,
                        if app.spotify_signing_in {
                            "Signing in…"
                        } else if signed_in {
                            "Sign in again"
                        } else {
                            "Sign in"
                        },
                    )
                    .clicked();
                    if signed_in {
                        disconnect = widgets::outline_button(ui, &p, "Sign out").clicked();
                    }
                });
            },
        );
    });
    if clicked {
        app.spotify_signing_in = true;
        app.backend.sign_in_spotify();
    }
    if disconnect {
        app.backend.sign_out_spotify();
    }

    let mut search_sync = app.settings.spotify_search_sync;
    widgets::setting_group(ui, &p, Some("Search"), |ui, g| {
        toggle_row(
            g,
            ui,
            &p,
            "setting-spotify-search-sync",
            "Sync recent searches",
            "Shares the music you open from search with your Spotify account.",
            &mut search_sync,
        );
    });
    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| s.spotify_search_sync = search_sync);

    widgets::setting_group(ui, &p, Some("Playback"), |ui, g| {
        g.row(
            ui,
            "Audio format",
            "Protected AAC audio from Spotify.",
            |_| {},
        );
        g.free(ui, |ui| {
            ui.label(
                RichText::new(
                    "Playback needs a connection and a supported protected-audio runtime.",
                )
                .font(theme::regular(11.0))
                .color(p.dim),
            );
        });
    });
    spotify_cache(app, ui);
}

fn spotify_cache(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let mut enabled = app.settings.spotify_cache_enabled;
    let mut limit = app.settings.spotify_cache_limit_mb;
    let mut clear = false;
    let usage = crate::spotify_drm::cache_usage_bytes();
    let usage_label = format!(
        "{:.1} MiB stored on this device.",
        usage as f64 / 1_048_576.0
    );
    let feedback_id = ui.id().with("spotify-cache-feedback");
    widgets::setting_group(ui, &p, Some("Song cache"), |ui, g| {
        toggle_row(
            g,
            ui,
            &p,
            "spotify-song-cache",
            "Cache songs",
            "Keeps encrypted audio on this device. Playback still needs a connection.",
            &mut enabled,
        );
        cache_limit(g, ui, &p, enabled, &mut limit, Provider::Spotify);
        g.row(ui, "Stored audio", &usage_label, |ui| {
            clear = widgets::outline_button(ui, &p, "Clear cache").clicked()
        });
    });
    if clear {
        let result = match crate::spotify_drm::clear_cache() {
            Ok(()) => (false, "Song cache cleared.".to_owned()),
            Err(error) => (true, format!("Could not clear song cache: {error}")),
        };
        ui.data_mut(|data| data.insert_temp(feedback_id, result));
    }
    if let Some((failed, message)) = ui.data(|data| data.get_temp::<(bool, String)>(feedback_id)) {
        if failed {
            problem(app, ui, &message);
        } else {
            note(app, ui, &message);
        }
    }
    let ctx = ui.ctx().clone();
    app.update_settings(&ctx, |s| {
        s.spotify_cache_enabled = enabled;
        s.spotify_cache_limit_mb = limit;
    });
}

fn sign_in(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    if let AuthState::Failed(msg) = &app.auth {
        ui.label(
            RichText::new(msg)
                .font(theme::regular(13.0))
                .color(p.danger),
        );
        ui.add_space(10.0);
    }

    ui.add_enabled_ui(!app.sign_in_busy, |ui| {
        widgets::setting_group(ui, &p, Some("Sign in to YouTube Music"), |ui, g| {
            let browsers = app
                .detected_browsers
                .get_or_insert_with(|| {
                    if crate::flatpak::sandboxed() {
                        Vec::new()
                    } else {
                        browser_cookies::detected()
                    }
                })
                .clone();
            let has_browsers = !browsers.is_empty();
            if has_browsers {
                browser_logins(app, ui, g, browsers);
            }
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            g.wide_row(
                ui,
                "Sign in with Google",
                "Opens a separate sign-in window.",
                |ui| {
                    let button = if !has_browsers {
                        widgets::pill_button(ui, &p, "Open sign-in window")
                    } else {
                        widgets::outline_button(ui, &p, "Open sign-in window")
                    };
                    if button.clicked() {
                        app.login_browser = None;
                        app.sign_in_error = None;
                        app.sign_in_busy = true;
                        app.backend.sign_in_from_window();
                    }
                },
            );
            paste_cookies(app, ui, g);
        });
    });
}

fn browser_logins(
    app: &mut App,
    ui: &mut egui::Ui,
    g: &mut widgets::Group,
    browsers: Vec<browser_cookies::Browser>,
) {
    let p = app.palette;
    g.wide_row(
        ui,
        "Use a browser login",
        "Choose the browser you use for YouTube Music.",
        |ui| {
            for (i, browser) in browsers.into_iter().enumerate() {
                let label = if app.sign_in_busy && app.login_browser.as_ref() == Some(&browser) {
                    format!("Checking {}…", browser.label)
                } else {
                    format!("Use my {} login", browser.label)
                };
                let button = if i == 0 {
                    widgets::pill_button(ui, &p, &label)
                } else {
                    widgets::outline_button(ui, &p, &label)
                };
                if button.clicked() {
                    app.import_from(browser);
                }
            }
        },
    );
    if let Some(browser) = &app.login_browser
        && app.sign_in_error.is_some()
    {
        let label = browser.label;
        g.wide_row(
            ui,
            &format!("Sign in to YouTube Music in {label}"),
            "Then return here and choose the same login again.",
            |ui| {
                if widgets::outline_button(ui, &p, &format!("Open {label}")).clicked()
                    && let Err(error) = browser.open_music()
                {
                    tracing::warn!(%error, label, "could not launch the selected browser");
                    app.sign_in_error = Some(format!(
                        "Couldn’t open {label}. Open music.youtube.com in {label} yourself."
                    ));
                }
            },
        );
    }
}

/// The way in when neither of the others can be used: the cookie header from a browser's
/// developer tools, pasted into [`crate::ui::paste_cookies`].
fn paste_cookies(app: &mut App, ui: &mut egui::Ui, g: &mut widgets::Group) {
    let p = app.palette;
    let mut clicked = false;
    g.row(
        ui,
        "Or paste cookies",
        "Copies the session from a browser's developer tools.",
        |ui| clicked = widgets::outline_button(ui, &p, "Paste").clicked(),
    );
    if clicked {
        app.paste_cookies_open = true;
    }
}

fn signed_in(app: &mut App, ui: &mut egui::Ui) {
    let p = app.palette;
    let account = match &app.auth {
        AuthState::SignedIn { account } => account.clone(),
        _ => String::new(),
    };
    let premium = app.premium;
    let mut sign_out = false;
    widgets::setting_group(ui, &p, Some("Account"), |ui, g| {
        // Naming the account is the point: it is YouTube confirming the session, not us
        // assuming it.
        g.row(
            ui,
            &if account.is_empty() {
                "Signed in".to_owned()
            } else {
                format!("Signed in as {account}")
            },
            "Your library and Home feed are synced.",
            |ui| sign_out = widgets::outline_button(ui, &p, "Sign out").clicked(),
        );
        // The Premium badge rides its own row: downloads follow it, so it should be seen.
        g.row(
            ui,
            "YouTube Premium",
            if premium {
                "Downloads are on."
            } else {
                "Downloads need YouTube Premium."
            },
            |ui| {
                if premium {
                    premium_badge(ui, &p);
                }
            },
        );
    });
    if sign_out {
        app.backend.sign_out();
    }
}

/// "Active": a small accent-tinted pill, painted by hand so a tall row cannot stretch it.
fn premium_badge(ui: &mut egui::Ui, palette: &crate::theme::Palette) {
    let galley = ui.fonts_mut(|f| {
        f.layout_no_wrap(
            "Active".to_owned(),
            theme::semibold(11.0),
            egui::Color32::PLACEHOLDER,
        )
    });
    let size = galley.size() + egui::vec2(18.0, 6.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect_filled(
        rect,
        egui::CornerRadius::same(255),
        palette.accent.gamma_multiply(0.16),
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, palette.accent);
}

/// Native icon choice; textures are decoded once and retained in egui's context cache.
fn app_icon_picker(app: &mut App, ui: &mut egui::Ui) {
    use crate::app_icon::AppIcon;
    let peak = app.listening.peak_week_minutes;
    let selected = AppIcon::current();
    ui.label(egui::RichText::new("App icon").size(18.0).strong());
    ui.add_space(12.0);

    let columns = ((ui.available_width() / 118.0).floor() as usize).clamp(1, 5);
    let mut choice = None;
    for finishes in AppIcon::ALL.chunk_by(|a, b| a.milestone().is_some() == b.milestone().is_some())
    {
        if finishes[0].milestone().is_some() {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new("Listening milestones")
                        .size(18.0)
                        .strong(),
                );
                let progress = match peak {
                    Some(minutes) => format!("Best week · {}h {}m", minutes / 60, minutes % 60),
                    None if app.listening.error.is_some() => "History unavailable".to_owned(),
                    None => "Loading history…".to_owned(),
                };
                ui.label(egui::RichText::new(progress).color(app.palette.secondary));
            });
            ui.label("Reach each milestone in one Monday–Sunday week to keep its finish.");
            ui.add_space(12.0);
        }
        for row in finishes.chunks(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                for &icon in row {
                    ui.push_id(icon.label(), |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(108.0);
                            let unlocked = icon.available_at(peak.unwrap_or(0)) == icon;
                            let status = match icon.milestone() {
                                _ if icon == selected => "Selected".to_owned(),
                                Some(hours) if !unlocked => format!("Unlock at {hours}h"),
                                Some(hours) => format!("{hours}h earned"),
                                None if icon == AppIcon::Ceramic => "Default".to_owned(),
                                None => " ".to_owned(),
                            };
                            if let Some(texture) = icon.texture(ui.ctx()) {
                                let image = egui::Image::new((
                                    texture.id(),
                                    egui::Vec2::splat(AppIcon::PREVIEW_POINTS),
                                ));
                                let response = ui.add_enabled(
                                    unlocked,
                                    egui::Button::new(image)
                                        .selected(icon == selected)
                                        .min_size(egui::vec2(108.0, 100.0))
                                        .corner_radius(12),
                                );
                                response.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::RadioButton,
                                        unlocked,
                                        icon == selected,
                                        format!("{} app icon. {}", icon.label(), status.trim()),
                                    )
                                });
                                if response
                                    .on_hover_text(format!("Use {}", icon.label()))
                                    .on_disabled_hover_text(&status)
                                    .clicked()
                                {
                                    choice = Some(icon);
                                }
                            }
                            ui.label(egui::RichText::new(icon.label()).size(12.0));
                            let color = if icon == selected {
                                app.palette.accent
                            } else {
                                app.palette.secondary
                            };
                            ui.label(egui::RichText::new(status).size(11.0).color(color));
                        });
                    });
                }
            });
            ui.add_space(10.0);
        }
    }
    ui.add_space(8.0);
    if let Some(icon) = choice {
        app.update_settings(&ui.ctx().clone(), |s| s.app_icon = icon);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue_cache_limit(
        ctx: &egui::Context,
        provider: Provider,
        applied: u64,
        value: u64,
        now: Instant,
    ) {
        let draft = CacheLimitDraft {
            text: value.to_string(),
            applied,
            error: None,
            pending: Some((value, now + CACHE_LIMIT_DEBOUNCE)),
        };
        ctx.data_mut(|data| data.insert_temp(cache_limit_draft_id(provider), draft));
    }

    #[test]
    fn pending_cache_limits_update_each_provider_once_when_due() {
        let ctx = egui::Context::default();
        let mut settings = Settings::default();
        let start = Instant::now();
        let spotify_due = start + Duration::from_secs(10);
        let youtube_due = start + Duration::from_secs(11);
        queue_cache_limit(
            &ctx,
            Provider::Spotify,
            settings.spotify_cache_limit_mb,
            256,
            start,
        );
        queue_cache_limit(
            &ctx,
            Provider::YouTubeMusic,
            settings.youtube_cache_limit_mb,
            96,
            start + Duration::from_secs(1),
        );

        assert!(pending_cache_limit_change(&ctx, &settings, start).is_none());
        let original_youtube = settings.youtube_cache_limit_mb;
        pending_cache_limit_change(&ctx, &settings, spotify_due).unwrap()(&mut settings);
        assert_eq!(settings.spotify_cache_limit_mb, 256);
        assert_eq!(settings.youtube_cache_limit_mb, original_youtube);
        assert!(pending_cache_limit_change(&ctx, &settings, spotify_due).is_none());
        pending_cache_limit_change(&ctx, &settings, youtube_due).unwrap()(&mut settings);
        assert_eq!(settings.spotify_cache_limit_mb, 256);
        assert_eq!(settings.youtube_cache_limit_mb, 96);
        assert!(pending_cache_limit_change(&ctx, &settings, youtube_due).is_none());
    }

    #[test]
    fn disabling_cache_cancels_the_pending_limit_before_reenabling() {
        let ctx = egui::Context::default();
        let mut settings = Settings::default();
        let start = Instant::now();
        queue_cache_limit(
            &ctx,
            Provider::Spotify,
            settings.spotify_cache_limit_mb,
            1,
            start,
        );
        queue_cache_limit(
            &ctx,
            Provider::YouTubeMusic,
            settings.youtube_cache_limit_mb,
            16,
            start,
        );

        settings.spotify_cache_enabled = false;
        settings.youtube_cache_enabled = false;
        assert!(pending_cache_limit_change(&ctx, &settings, start).is_none());
        settings.spotify_cache_enabled = true;
        settings.youtube_cache_enabled = true;
        assert!(
            pending_cache_limit_change(&ctx, &settings, start + Duration::from_secs(10)).is_none()
        );
    }

    #[test]
    fn clicking_the_current_cache_preset_cancels_a_pending_custom_limit() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let palette = theme::Palette::dark();
        let mut settings = Settings::default();
        let start = Instant::now();
        queue_cache_limit(&ctx, Provider::Spotify, 512, 1, start);

        let mut pass = |events| {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    widgets::setting_group(ui, &palette, None, |ui, group| {
                        cache_limit(
                            group,
                            ui,
                            &palette,
                            settings.spotify_cache_enabled,
                            &mut settings.spotify_cache_limit_mb,
                            Provider::Spotify,
                        );
                    });
                },
            )
        };
        let first_frame = pass(vec![]);
        let preset = first_frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(label) if label.galley.text() == "512 MiB" => {
                    Some(label.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("512 MiB preset should be visible");
        first_frame.drop_without_applying_deltas();
        pass(vec![egui::Event::PointerMoved(preset)]).drop_without_applying_deltas();
        for pressed in [true, false] {
            pass(vec![egui::Event::PointerButton {
                pos: preset,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }])
            .drop_without_applying_deltas();
        }

        assert_eq!(settings.spotify_cache_limit_mb, 512);
        assert!(
            pending_cache_limit_change(&ctx, &settings, start + Duration::from_secs(10)).is_none()
        );
    }

    #[test]
    fn custom_cache_limit_waits_ten_seconds_after_the_last_edit() {
        let start = Instant::now();
        let range = 1..=1_048_576;
        let mut draft = CacheLimitDraft::new(2048);
        draft.text = "4".to_owned();
        draft.edit(&range, start);
        let corrected = start + Duration::from_secs(9);
        assert_eq!(draft.apply_if_due(corrected), None);
        assert_eq!(draft.applied, 2048);

        draft.text = "004096".to_owned();
        draft.edit(&range, corrected);
        assert_eq!(draft.apply_if_due(start + Duration::from_secs(10)), None);
        assert_eq!(
            draft.apply_if_due(corrected + Duration::from_millis(9999)),
            None
        );
        assert_eq!(
            draft.apply_if_due(corrected + Duration::from_secs(10)),
            Some(4096)
        );
        assert_eq!(draft.applied, 4096);
        assert_eq!(draft.text, "004096");
        assert!(draft.error.is_none());
        assert_eq!(
            draft.apply_if_due(corrected + Duration::from_secs(11)),
            None
        );
    }

    #[test]
    fn custom_cache_limit_keeps_the_saved_value_while_an_edit_is_invalid() {
        let start = Instant::now();
        let range = 16..=128;
        let mut draft = CacheLimitDraft::new(64);
        for text in ["", "1", "12", "129", "18446744073709551616", "abc"] {
            draft.text = "16".to_owned();
            draft.edit(&range, start);
            draft.text = text.to_owned();
            draft.edit(&range, start + Duration::from_secs(1));
            assert_eq!(draft.apply_if_due(start + Duration::from_secs(11)), None);
            assert_eq!(draft.applied, 64);
            assert_eq!(draft.text, text);
            assert!(draft.error.is_some());
        }
    }

    #[test]
    fn every_tab_has_its_own_label_and_the_first_is_the_default() {
        let labels: Vec<&str> = SettingsTab::ALL.iter().map(|t| t.label()).collect();
        let mut unique = labels.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), SettingsTab::ALL.len());
        assert_eq!(SettingsTab::default(), SettingsTab::ALL[0]);
        assert_eq!(
            labels,
            [
                "Appearance",
                "Playback",
                "Providers",
                "Shortcuts",
                "System",
                "Discord",
                "About"
            ]
        );
    }
}
