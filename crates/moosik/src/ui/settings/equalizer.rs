use std::time::Duration;

use egui::{Align, Align2, Color32, Key, Layout, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::app::{App, Route};
use crate::chrome::glass;
use crate::equalizer::{BINS, Bands, Boost, Effect, Equalizer, Genre, HZ, LIMIT, Preset, Sound};
use crate::icons::Icon;
use crate::theme::{self, Palette};
use crate::widgets;

#[derive(Default)]
pub(crate) struct EqualizerEditor {
    drag: Option<(usize, i8, f32)>,
    preview: Option<Sound>,
    graph_visible: bool,
    name: Option<Preset>,
    focus_name: bool,
}

#[derive(Default)]
struct Readout {
    genre: Option<Genre>,
    spotify: bool,
    failed: bool,
    spectrum_failed: bool,
    rate: u32,
    levels: [f32; BINS],
}

fn spotify(app: &App) -> bool {
    app.shown_device().is_some()
        || app
            .now
            .track
            .as_ref()
            .is_some_and(|track| track.is_spotify())
}

pub(crate) fn sync_equalizer(app: &mut App, ctx: &egui::Context, hidden: bool) {
    let eq = &app.settings.equalizer;
    let visible = std::mem::take(&mut app.eq_editor.graph_visible)
        && !hidden
        && !app.fs.open
        && !app.video_open
        && app.settings_tab == super::SettingsTab::Playback
        && matches!(app.current_route(), Route::Settings)
        && !ctx
            .input(|i| i.viewport().occluded == Some(true) || i.viewport().minimized == Some(true))
        && !spotify(app);
    if !visible {
        app.eq_editor.preview = None;
        app.eq_editor.drag = None;
    }
    let playing = app.playback_started && !app.player_state.paused && !app.player_state.idle;
    let meter = visible && eq.sound.enabled && eq.spectrum && playing;
    let genres = if eq.sound.enabled && eq.sound.auto_genre && !spotify(app) {
        app.now
            .track
            .as_ref()
            .and_then(|t| app.listening.track_genres(&t.video_id))
    } else {
        None
    };
    if let Some(player) = &mut app.player
        && player.sync_equalizer(eq.sound, app.eq_editor.preview, playing, meter, genres)
    {
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let mut eq = app.settings.equalizer.clone();
    let mut readout = Readout {
        spotify: spotify(app),
        rate: 48000,
        ..Default::default()
    };
    if let Some(player) = &app.player {
        let processing = player.equalizer.state();
        readout.genre = processing.genre;
        readout.failed = processing.failed;
        readout.spectrum_failed = processing.spectrum_failed;
        readout.rate = processing.rate();
        readout.levels = processing.levels;
    }
    let editor = &mut app.eq_editor;
    if let Some(sound) = editor.preview {
        eq.sound = sound;
    }
    editor.panel(ui, &app.palette, &mut eq, &readout);
    if editor.drag.is_some() {
        editor.preview = (!eq.sound.auto_genre).then_some(eq.sound);
    } else {
        editor.preview = None;
        if eq != app.settings.equalizer {
            app.update_settings(ui.ctx(), |s| s.equalizer = eq);
            ui.ctx().request_repaint();
        }
    }
    ui.add_space(16.0);
}

impl EqualizerEditor {
    fn panel(&mut self, ui: &mut Ui, p: &Palette, eq: &mut Equalizer, state: &Readout) {
        let fill = if p.glow.is_some() {
            p.text.gamma_multiply(0.055)
        } else {
            p.glass(p.surface)
        };
        let frame = egui::Frame::NONE
            .fill(fill)
            .corner_radius(18)
            .inner_margin(15)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(8.0, 11.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Equalizer")
                            .font(theme::semibold(18.0))
                            .color(p.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let power = widgets::toggle_enabled(
                            ui,
                            p,
                            ui.id().with("eq-power"),
                            &mut eq.sound.enabled,
                            !state.spotify,
                        );
                        power.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Checkbox,
                                power.enabled(),
                                eq.sound.enabled,
                                "Equalizer",
                            )
                        });
                        if state.spotify {
                            ui.label(
                                RichText::new("Bypassed for Spotify")
                                    .font(theme::medium(13.0))
                                    .color(p.secondary),
                            );
                        }
                    });
                });
                ui.add_enabled_ui(eq.sound.enabled && !state.spotify, |ui| {
                    ui.set_width(ui.available_width());
                    let manual = eq.sound.half_db;
                    eq.sound = eq.sound.for_genre(state.genre);
                    self.toolbar(ui, p, eq);
                    self.graph(ui, p, eq, state);
                    footer(ui, p, &mut eq.sound, state.rate);
                    if eq.sound.auto_genre {
                        eq.sound.half_db = manual;
                    }
                    options(ui, p, &mut eq.sound, state.genre);
                });
                if eq.sound.enabled && !state.spotify {
                    let warning = if state.failed {
                        Some("Equalizer unavailable for this audio output.")
                    } else if eq.spectrum && state.spectrum_failed {
                        Some("Spectrum unavailable for this audio format.")
                    } else {
                        None
                    };
                    if let Some(text) = warning {
                        ui.label(RichText::new(text).color(p.warning));
                    }
                }
            });
        glass::rim(ui.painter(), p, frame.response.rect, 18.0, 0.82);
        if let Some(draft) = &mut self.name {
            let name = &mut draft.name;
            let modal = widgets::naming_modal("save-eq-preset", p).show(ui.ctx(), |ui| {
                ui.set_width(300.0);
                ui.label(
                    RichText::new("Save preset")
                        .font(theme::semibold(18.0))
                        .color(p.text),
                );
                ui.add_space(10.0);
                let entered = widgets::name_field(
                    ui,
                    p,
                    name,
                    "Preset name",
                    std::mem::take(&mut self.focus_name),
                );
                let valid = eq.validate_name(name);
                if !name.is_empty()
                    && let Err(error) = valid
                {
                    ui.label(RichText::new(error).color(p.warning));
                }
                widgets::name_actions(ui, p, "Save", valid.is_ok(), entered)
            });
            if modal.inner.0 {
                eq.presets.push(Preset {
                    name: name.trim().to_owned(),
                    half_db: draft.half_db,
                });
            }
            if modal.inner.0 || modal.inner.1 || modal.should_close() {
                self.name = None;
            }
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, p: &Palette, eq: &mut Equalizer) {
        let width = ui.available_width();
        let stacked = width < 530.0;
        let compact = width < 645.0;
        ui.horizontal(|ui| {
            let dropdown_width = if stacked {
                (width - 122.0).clamp(96.0, 180.0)
            } else if compact {
                116.0
            } else {
                180.0
            };
            preset_menu(ui, p, eq, dropdown_width);
            let custom = eq.name() == "Custom";
            let save = ui
                .add_enabled_ui(custom, |ui| widgets::chip(ui, p, "Save preset", false))
                .inner;
            save.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, save.enabled(), "Save preset")
            });
            if save
                .on_disabled_hover_text("Adjust a band to save a new preset")
                .clicked()
            {
                self.name = Some(Preset {
                    name: String::new(),
                    half_db: eq.sound.half_db,
                });
                self.focus_name = true;
            }
            if !stacked {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    view_controls(ui, p, eq, compact)
                });
            }
        });
        if stacked {
            ui.horizontal(|ui| view_controls(ui, p, eq, width < 316.0));
        }
    }
}

fn preset_menu(ui: &mut Ui, p: &Palette, eq: &mut Equalizer, width: f32) {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    let current = eq.name();
    let font = theme::semibold(13.0);
    let label = widgets::truncate_to(ui, current, font.clone(), width - 40.0);
    ui.painter().rect_filled(
        rect,
        16,
        p.control_fill(if response.hovered() { 1.0 } else { 0.0 }),
    );
    glass::rim(ui.painter(), p, rect, 16.0, 0.8);
    ui.painter().text(
        rect.left_center() + vec2(13.0, 0.0),
        Align2::LEFT_CENTER,
        label.as_ref(),
        font,
        p.text,
    );
    Icon::ChevronDown.image(p.secondary, 14.0).paint_at(
        ui,
        Rect::from_center_size(rect.right_center() - vec2(16.0, 0.0), vec2(14.0, 14.0)),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), current)
    });
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("Preset · {current}"));
    let mut choice = None;
    egui::Popup::from_response(&response)
        .id(ui.id().with("eq-presets"))
        .kind(egui::PopupKind::Menu)
        .frame(widgets::menu_frame(ui, p))
        .layout(Layout::top_down_justified(Align::Min))
        .width(218.0)
        .gap(4.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .open_memory(response.clicked().then_some(egui::SetOpenCommand::Toggle))
        .show(|ui| {
            egui::ScrollArea::vertical()
                .max_height(236.0)
                .show(ui, |ui| {
                    for (label, bands) in eq.choices() {
                        let row = widgets::text_dropdown_row(ui, p, label, label == current);
                        row.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                row.enabled(),
                                label,
                            )
                        });
                        if row.clicked() {
                            choice = Some(bands);
                            ui.close();
                        }
                    }
                });
        });
    if let Some(bands) = choice {
        eq.sound.auto_genre = false;
        eq.sound.half_db = bands;
    }
}

fn view_controls(ui: &mut Ui, p: &Palette, eq: &mut Equalizer, compact: bool) {
    let reset = |ui: &mut Ui, eq: &mut Equalizer| {
        let reset = widgets::icon_button(ui, p, Icon::RefreshCw, 18.0, false);
        reset.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, reset.enabled(), "Reset equalizer")
        });
        if reset.on_hover_text("Reset bands and effect").clicked() {
            eq.sound.half_db = [0; 6];
            eq.sound.auto_genre = false;
            eq.sound.effect = Effect::None;
        }
    };
    let spectrum = |ui: &mut Ui, eq: &mut Equalizer| {
        let spectrum = widgets::chip(ui, p, "Spectrum", eq.spectrum);
        spectrum.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::Checkbox,
                spectrum.enabled(),
                eq.spectrum,
                "Spectrum",
            )
        });
        if spectrum.clicked() {
            eq.spectrum = !eq.spectrum;
        }
    };
    let rtl = ui.layout().main_dir() == egui::Direction::RightToLeft;
    if rtl {
        reset(ui, eq);
        spectrum(ui, eq);
    }
    let (rect, _) = ui.allocate_exact_size(
        vec2(if compact { 72.0 } else { 152.0 }, 32.0),
        Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, 16, p.window.gamma_multiply(0.42));
    for (i, label) in ["Curve", "Sliders"].into_iter().enumerate() {
        let rect = Rect::from_min_size(
            rect.min + vec2(i as f32 * rect.width() / 2.0, 0.0),
            vec2(rect.width() / 2.0, 32.0),
        )
        .shrink(2.0);
        let response = ui.interact(rect, ui.id().with(label), Sense::click());
        if response.clicked() {
            eq.sliders = i == 1;
        }
        let selected = eq.sliders == (i == 1);
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::RadioButton,
                response.enabled(),
                selected,
                label,
            )
        });
        if selected || response.hovered() || response.has_focus() {
            ui.painter().rect_filled(
                rect,
                14,
                p.text.gamma_multiply(if selected { 0.16 } else { 0.07 }),
            );
            glass::rim(ui.painter(), p, rect, 14.0, 0.9);
        }
        let c = if selected { p.text } else { p.secondary };
        let centre = rect.center();
        let icon = if compact {
            centre
        } else {
            centre - vec2(22.0, 0.0)
        };
        if i == 0 {
            let curve = (0..=16)
                .map(|j| {
                    pos2(
                        icon.x + j as f32 - 8.0,
                        icon.y + 3.0 - 7.0 * (std::f32::consts::PI * j as f32 / 16.0).sin().powi(2),
                    )
                })
                .collect();
            ui.painter()
                .add(egui::Shape::line(curve, Stroke::new(1.4, c)));
        } else {
            Icon::SlidersHorizontal
                .image(c, 14.0)
                .paint_at(ui, Rect::from_center_size(icon, vec2(14.0, 14.0)));
        }
        if !compact {
            ui.painter().text(
                centre + vec2(9.0, 0.0),
                Align2::CENTER_CENTER,
                label,
                theme::semibold(12.0),
                c,
            );
        }
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label);
    }
    if !rtl {
        spectrum(ui, eq);
        reset(ui, eq);
    }
}

fn footer(ui: &mut Ui, p: &Palette, sound: &mut Sound, rate: u32) {
    let stacked = ui.available_width() < 396.0;
    let effects = |ui: &mut Ui, sound: &mut Sound| {
        let label = |ui: &mut Ui| {
            ui.label(
                RichText::new("Effect")
                    .font(theme::semibold(13.0))
                    .color(p.text),
            );
        };
        if stacked {
            label(ui);
        }
        if let Some(i) = widgets::text_dropdown(
            ui,
            p,
            ui.id().with("eq-effect"),
            sound.effect.label(),
            &Effect::ALL.map(Effect::label),
        ) {
            sound.effect = Effect::ALL[i];
        }
        if !stacked {
            label(ui);
        }
    };
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        let toggle = widgets::toggle(ui, p, ui.id().with("eq-auto"), &mut sound.auto_preamp);
        toggle.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::Checkbox,
                toggle.enabled(),
                sound.auto_preamp,
                "Auto preamp",
            )
        });
        ui.label(
            RichText::new("Auto preamp")
                .font(theme::semibold(13.0))
                .color(p.text),
        )
        .on_hover_text("Reduces the input level to leave room for boosts.");
        if sound.auto_preamp && sound.enabled {
            ui.label(
                RichText::new(format!("{:.1} dB", sound.preamp(rate)))
                    .font(theme::medium(12.0))
                    .color(p.secondary),
            );
        }
        if !stacked {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                effects(ui, sound);
            });
        }
    });
    if stacked {
        ui.horizontal(|ui| effects(ui, sound));
    }
}

fn options(ui: &mut Ui, p: &Palette, sound: &mut Sound, genre: Option<Genre>) {
    let stacked = ui.available_width() < 456.0;
    let boost = |ui: &mut Ui, sound: &mut Sound| {
        let label = |ui: &mut Ui| {
            ui.label(
                RichText::new("Volume boost")
                    .font(theme::semibold(13.0))
                    .color(p.text),
            )
            .on_hover_text(
                "Raises quiet passages with gentle compression and a peak limiter. Start at +3 dB.",
            );
        };
        if stacked {
            label(ui);
        }
        if let Some(i) = widgets::text_dropdown(
            ui,
            p,
            ui.id().with("eq-boost"),
            sound.boost.label(),
            &Boost::ALL.map(Boost::label),
        ) {
            sound.boost = Boost::ALL[i];
        }
        if !stacked {
            label(ui);
        }
    };
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        let toggle = widgets::toggle(ui, p, ui.id().with("eq-genre"), &mut sound.auto_genre);
        toggle.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::Checkbox,
                toggle.enabled(),
                sound.auto_genre,
                "Auto genre",
            )
        });
        let hint = concat!(
            "Uses embedded genres and song tags from Listening stats. ",
            "Untagged songs keep your curve. Choose a preset or edit a band to switch to manual."
        );
        toggle.on_hover_text(hint);
        ui.label(
            RichText::new("Auto genre")
                .font(theme::semibold(13.0))
                .color(p.text),
        )
        .on_hover_text(hint);
        if sound.auto_genre {
            ui.label(
                RichText::new(genre.map_or("Manual curve", |g| g.label))
                    .font(theme::medium(12.0))
                    .color(p.secondary),
            );
        }
        if !stacked {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| boost(ui, sound));
        }
    });
    if stacked {
        ui.horizontal(|ui| boost(ui, sound));
    }
}

struct Plot {
    area: Rect,
    step: f32,
}

impl Plot {
    fn point(&self, band: f32, gain: f32) -> egui::Pos2 {
        pos2(
            self.area.left() + band * self.area.width() / 5.0,
            self.area.center().y - gain * self.step,
        )
    }

    fn spectrum(&self, painter: &egui::Painter, p: &Palette, levels: &[f32; BINS]) {
        let count = (self.area.width() / 4.0) as usize;
        for i in 0..count {
            let x = i as f32 / count as f32;
            let sample = x * (BINS - 1) as f32;
            let j = sample as usize;
            let gain = egui::lerp(levels[j]..=levels[j + 1], sample.fract());
            if gain > 0.01 {
                let foot = self.point(x * 5.0, -18.0);
                let top = foot - vec2(0.0, self.area.height() * gain * 0.85);
                painter.line_segment(
                    [foot, top],
                    Stroke::new(2.7, p.secondary.gamma_multiply(0.21)),
                );
            }
        }
    }

    fn curve(&self, painter: &egui::Painter, p: &Palette, bands: Bands) {
        let values = bands.map(f32::from);
        let mut slopes = [0.0; 6];
        for i in 1..5 {
            let a = values[i] - values[i - 1];
            let b = values[i + 1] - values[i];
            if a * b > 0.0 {
                slopes[i] = 2.0 * a * b / (a + b);
            }
        }
        let mut last = self.point(0.0, values[0]);
        for i in 0..5 {
            let mut points = vec![last];
            for part in 1..=32 {
                let t = part as f32 / 32.0;
                let value = egui::lerp(values[i]..=values[i + 1], t * t * (3.0 - 2.0 * t))
                    + t * (1.0 - t) * ((1.0 - t) * slopes[i] - t * slopes[i + 1]);
                last = self.point(i as f32 + t, value);
                points.push(last);
            }
            let tint = tint(p, i as f32 + 0.5);
            painter.add(egui::Shape::line(
                points.clone(),
                Stroke::new(5.0, tint.gamma_multiply(0.065)),
            ));
            painter.add(egui::Shape::line(points, Stroke::new(1.7, tint)));
        }
    }
}

fn tint(p: &Palette, band: f32) -> Color32 {
    if p.glow.is_none() {
        return p.accent;
    }
    let mid = Color32::from_rgb(206, 196, 255);
    if band <= 2.5 {
        Color32::from_rgb(163, 227, 255).lerp_to_gamma(mid, band / 2.5)
    } else {
        mid.lerp_to_gamma(Color32::from_rgb(255, 199, 220), (band - 2.5) / 2.5)
    }
}

impl EqualizerEditor {
    fn graph(&mut self, ui: &mut Ui, p: &Palette, eq: &mut Equalizer, state: &Readout) {
        let width = ui.available_width();
        let compact = width < 620.0;
        let (rect, _) = ui.allocate_exact_size(
            vec2(width, if compact { 172.0 } else { 222.0 }),
            Sense::hover(),
        );
        self.graph_visible = ui.is_rect_visible(rect);
        if !self.graph_visible {
            return;
        }
        let area = Rect::from_min_max(
            rect.left_top() + vec2((width * 0.105).max(48.0), 33.0),
            rect.right_bottom() - vec2((width * 0.08).max(23.0), 33.0),
        );
        let plot = Plot {
            area,
            step: area.height() / 36.0,
        };
        let painter = ui.painter_at(rect);
        let bg = if p.glow.is_some() {
            Color32::from_rgba_unmultiplied(12, 10, 24, 217)
        } else {
            p.glass(p.window)
        };
        painter.rect_filled(rect, 14, bg);
        let left = area.left() - (area.left() - rect.left()) * 0.48;
        let right = rect.right() - (rect.right() - area.right()) * 0.4;
        let axis = |y, label: &str| {
            painter.text(
                pos2(left - 5.0, y),
                Align2::RIGHT_CENTER,
                label,
                theme::medium(11.5),
                p.secondary,
            );
        };
        axis(rect.top() + 16.0, "dB");
        axis(rect.bottom() - 16.0, "Hz");
        for n in [-6, -3, 0, 3, 6] {
            let y = plot.point(0.0, 2.0 * n as f32).y;
            let c = p.text.gamma_multiply(if n == 0 { 0.17 } else { 0.055 });
            painter.hline(left..=right, y, Stroke::new(1.0, c));
            axis(
                y,
                &if n == 0 {
                    "0".to_owned()
                } else {
                    format!("{n:+}")
                },
            );
        }
        if eq.spectrum && ui.is_enabled() {
            plot.spectrum(&painter, p, &state.levels);
        }
        let mut active = [false; 6];
        let before = eq.sound.half_db;
        for (i, gain) in eq.sound.half_db.iter_mut().enumerate() {
            let pos = plot.point(i as f32, f32::from(*gain));
            let hit = Rect::from_center_size(pos, vec2((area.width() / 5.0).min(36.0), 32.0));
            let response = ui.interact(hit, ui.id().with(("eq-band", i)), Sense::click_and_drag());
            let started = response.drag_started_by(egui::PointerButton::Primary);
            if response.clicked() || started {
                response.request_focus();
            }
            if started && let Some(press) = ui.input(|input| input.pointer.press_origin()) {
                self.drag = Some((i, *gain, press.y));
            }
            if let Some((index, origin, start_y)) = self.drag
                && index == i
            {
                if let Some(pointer) = response.interact_pointer_pos() {
                    *gain = (f32::from(origin) - (pointer.y - start_y) / plot.step)
                        .round()
                        .clamp(-18.0, 18.0) as i8;
                    ui.ctx().request_repaint_after(Duration::from_millis(40));
                }
                if response.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                    self.drag = None;
                    ui.ctx().request_repaint();
                }
            }
            if response.double_clicked() {
                *gain = 0;
            }
            if response.has_focus() && ui.is_enabled() {
                ui.memory_mut(|m| {
                    m.set_focus_lock_filter(
                        response.id,
                        egui::EventFilter {
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            ..Default::default()
                        },
                    )
                });
                ui.input(|input| {
                    let step = if input.modifiers.shift { 4 } else { 1 };
                    if input.key_pressed(Key::ArrowUp) || input.key_pressed(Key::ArrowRight) {
                        *gain = gain.saturating_add(step).min(LIMIT);
                    } else if input.key_pressed(Key::ArrowDown) || input.key_pressed(Key::ArrowLeft)
                    {
                        *gain = gain.saturating_sub(step).max(-LIMIT);
                    } else if input.key_pressed(Key::Home) {
                        *gain = -LIMIT;
                    } else if input.key_pressed(Key::End) {
                        *gain = LIMIT;
                    } else if input.key_pressed(Key::Delete) || input.key_pressed(Key::Num0) {
                        *gain = 0;
                    }
                });
            }
            let label = format!("{} Hz", HZ[i]);
            response.widget_info(|| {
                egui::WidgetInfo::slider(response.enabled(), f64::from(*gain) / 2.0, &label)
            });
            active[i] = response.hovered() || response.dragged() || response.has_focus();
            response
                .on_hover_and_drag_cursor(egui::CursorIcon::ResizeVertical)
                .on_hover_text(format!(
                    "{label} · Drag or use arrow keys. Double-click to reset."
                ));
        }
        if eq.sound.half_db != before {
            eq.sound.auto_genre = false;
        }
        if !eq.sliders {
            plot.curve(&painter, p, eq.sound.half_db);
        }
        for (i, hz) in ["60", "150", "400", "1k", "2.4k", "15k"]
            .into_iter()
            .enumerate()
        {
            let gain = eq.sound.half_db[i];
            let dot = plot.point(i as f32, f32::from(gain));
            let c = tint(p, i as f32);
            let label = if gain == 0 {
                "0".to_string()
            } else {
                format!("{:+}", eq.sound.db(i))
            };
            let size = if compact { 11.5 } else { 12.5 };
            painter.text(
                pos2(dot.x, rect.top() + 16.0),
                Align2::CENTER_CENTER,
                label,
                theme::semibold(size),
                p.text,
            );
            painter.text(
                pos2(dot.x, rect.bottom() - 16.0),
                Align2::CENTER_CENTER,
                hz,
                theme::medium(size),
                p.secondary,
            );
            let stroke = if eq.sliders { 4.0 } else { 1.0 };
            painter.vline(
                dot.x,
                area.y_range(),
                Stroke::new(
                    stroke,
                    p.text.gamma_multiply(if eq.sliders { 0.13 } else { 0.035 }),
                ),
            );
            painter.line_segment(
                [plot.point(i as f32, 0.0), dot],
                Stroke::new(
                    stroke,
                    c.gamma_multiply(if eq.sliders { 0.85 } else { 0.32 }),
                ),
            );
            let size = if eq.sliders {
                vec2(24.0, 11.0)
            } else {
                vec2(9.0, 9.0)
            };
            let handle = Rect::from_center_size(dot, size);
            for r in [2.0, 4.0, 7.0] {
                painter.rect_filled(
                    handle.expand(r),
                    16,
                    c.gamma_multiply(if active[i] { 0.24 } else { 0.095 }),
                );
            }
            painter.rect_filled(handle, 6, if p.dark { Color32::WHITE } else { c });
            if active[i] {
                painter.rect_stroke(
                    handle.expand(4.0),
                    12,
                    Stroke::new(1.2, c),
                    egui::StrokeKind::Outside,
                );
            }
        }
    }
}

#[cfg(all(test, feature = "ui-check"))]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    #[ignore = "renders the equalizer to MOOSIK_UI_CHECK_DIR"]
    fn render_equalizer() {
        let dir = std::path::PathBuf::from(std::env::var_os("MOOSIK_UI_CHECK_DIR").unwrap());
        let afterglow =
            theme::custom::parse("Afterglow", include_str!("../../../themes/Afterglow.css"))
                .unwrap()
                .palette();
        for (label, size, palette) in [
            ("wide", [1010.0, 592.0], afterglow),
            ("narrow", [632.0, 582.0], afterglow),
            ("sliders", [900.0, 592.0], afterglow),
            ("spotify", [640.0, 582.0], afterglow),
            ("light", [434.0, 695.0], Palette::light()),
            ("off", [910.0, 592.0], Palette::dark()),
        ] {
            let mut installed = false;
            let mut editor = EqualizerEditor::default();
            let mut eq = Equalizer::default();
            eq.sound.enabled = label != "off";
            if eq.sound.enabled {
                eq.sound.half_db = crate::equalizer::PRESETS[5].1;
            }
            eq.sliders = label == "sliders";
            eq.sound.auto_genre = matches!(label, "sliders" | "narrow" | "light");
            if label == "wide" || eq.sound.auto_genre {
                eq.sound.boost = Boost::Low;
            }
            if eq.sliders {
                eq.sound.effect = Effect::Underwater;
            }
            let state = Readout {
                genre: crate::equalizer::match_genre("Rock").filter(|_| eq.sound.auto_genre),
                spotify: label == "spotify",
                rate: 48000,
                levels: [
                    0.58, 0.69, 0.54, 0.62, 0.49, 0.34, 0.39, 0.28, 0.20, 0.30, 0.36, 0.42, 0.27,
                    0.19, 0.13, 0.24, 0.14, 0.10, 0.14, 0.06, 0.01,
                ],
                ..Default::default()
            };
            let mut h = Harness::builder().with_size(size).build_ui(|ui| {
                if !installed {
                    theme::install(ui.ctx());
                    theme::apply(ui.ctx(), &palette);
                    installed = true;
                    return;
                }
                crate::chrome::paint_background(ui, &palette, false);
                if let Some(glow) = palette.glow {
                    glass::paint_glow(ui, &palette, glow, None, false);
                }
                egui::Frame::NONE
                    .fill(palette.shell_fill())
                    .corner_radius(theme::PANEL_RADIUS)
                    .inner_margin(theme::PAGE_INSET_X as i8)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        crate::ui::page_title(ui, &palette, "Settings");
                        ui.horizontal_wrapped(|ui| {
                            for tab in super::super::SettingsTab::ALL {
                                widgets::chip(
                                    ui,
                                    &palette,
                                    tab.label(),
                                    tab == super::super::SettingsTab::Playback,
                                );
                            }
                        });
                        ui.add_space(20.0);
                        editor.panel(ui, &palette, &mut eq, &state);
                    });
            });
            for _ in 0..4 {
                h.step();
            }
            h.render()
                .unwrap()
                .save(dir.join(format!("eq-{label}.png")))
                .unwrap();
        }
    }

    #[test]
    fn edit_bands_and_recall_named_preset() {
        let p = Palette::dark();
        let mut installed = false;
        let mut editor = EqualizerEditor::default();
        let mut eq = Equalizer::default();
        eq.sound.enabled = true;
        let mut h = Harness::builder().with_size([810.0, 560.0]).build_ui_state(
            |ui, eq| {
                if !installed {
                    theme::install(ui.ctx());
                    theme::apply(ui.ctx(), &p);
                    installed = true;
                    return;
                }
                editor.panel(
                    ui,
                    &p,
                    eq,
                    &Readout {
                        rate: 48000,
                        ..Default::default()
                    },
                );
            },
            eq,
        );
        h.step();
        h.step();
        h.get_by_label("1000 Hz").click();
        h.run();
        h.key_press(Key::ArrowUp);
        h.run();
        assert_eq!(h.state().sound.half_db, [0, 0, 0, 1, 0, 0]);
        h.key_press(Key::End);
        h.run();
        assert_eq!(h.state().sound.half_db[3], LIMIT);
        h.key_press(Key::Delete);
        h.run();
        assert_eq!(h.state().sound.half_db, [0; 6]);
        h.get_by_label("Sliders").click();
        h.run();
        assert!(h.state().sliders);
        let start = h.get_by_label("150 Hz").rect().center() - vec2(0.0, 7.0);
        h.hover_at(start);
        h.drag_at(start);
        h.hover_at(start + vec2(13.0, 0.0));
        h.step();
        assert_eq!(h.state().sound.half_db, [0; 6]);
        let end = start + vec2(13.0, -26.0);
        h.drop_at(end);
        h.step();
        assert_eq!(h.state().sound.half_db, [0, 6, 0, 0, 0, 0]);
        h.get_by_label("Save preset").click();
        h.step();
        h.step();
        h.event(egui::Event::Text("Headphones".into()));
        h.step();
        h.key_press(Key::Enter);
        h.step();
        h.step();
        assert_eq!(h.state().name(), "Headphones");
        h.get_by_label("Reset equalizer").click();
        h.step();
        h.step();
        assert_eq!(h.state().name(), "Flat");
        h.get_by_label("Flat").click();
        h.step();
        h.step();
        h.get_by_label("Headphones").click();
        h.step();
        assert_eq!(h.state().sound.half_db, [0, 6, 0, 0, 0, 0]);
        h.get_by_label("Spectrum").click();
        h.step();
        assert!(!h.state().spectrum);
        h.get_all_by_label("Auto genre").next().unwrap().click();
        h.step();
        assert!(h.state().sound.auto_genre);
        h.get_by_label("1000 Hz").click();
        h.step();
        h.key_press(Key::ArrowDown);
        h.step();
        assert!(!h.state().sound.auto_genre);
    }
}
