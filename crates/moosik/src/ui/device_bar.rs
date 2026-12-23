//! The player bar while another Spotify device is the one playing.

use egui::{Rect, Sense, vec2};

use super::player_bar::{
    BAR_ART_PT, CONTROL_GAP, FIELD_MAX_W, FULL_FIELD_MIN, PLAY_DIAMETER, SEEK_DY, TRANSPORT_DY,
    TRANSPORT_ICON_BOX, TRANSPORT_W, full_field_w, seek_width,
};
use crate::app::{App, DeviceAction};
use crate::icons::Icon;
use crate::theme::{self, Palette};
use crate::widgets;

/// The volume track and its mute button.
const VOLUME_W: f32 = 76.0 + CONTROL_GAP + 30.0;
const DEVICE_ICON: f32 = 13.0;

struct View<'a> {
    device: &'a str,
    title: &'a str,
    artists: String,
    paused: bool,
    position: f64,
    duration: f64,
    volume: Option<f64>,
    unmute_to: f64,
    controllable: bool,
    can_skip_next: bool,
    /// Back to the previous song, or to the start of this one.
    can_go_back: bool,
    can_seek: bool,
    /// Moosik has a song of its own to go back to.
    can_hide: bool,
}

pub(crate) fn device_bar(app: &mut App, ui: &mut egui::Ui) {
    let Some(device) = app.shown_device() else {
        return;
    };
    let playback = device.playback();
    let paused = playback.paused;
    let (device_name, track) = (device.name().to_owned(), device.track.clone());
    let view = View {
        device: &device_name,
        title: &track.title,
        artists: track.artist_line(),
        paused,
        position: device.position(),
        duration: device.duration(),
        volume: playback.volume,
        unmute_to: device.unmute_to,
        controllable: playback.controllable,
        can_skip_next: playback.can_skip_next,
        can_go_back: playback.can_skip_previous || playback.can_seek,
        can_seek: playback.can_seek,
        can_hide: app.now.track.is_some(),
    };
    let palette = app.palette;
    let art = super::art_texture(
        &mut app.images,
        &app.backend,
        ui.ctx(),
        track.thumbnail.as_ref(),
        BAR_ART_PT,
    );
    let action = show(ui, &palette, art, &view);
    if !paused {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(1));
    }
    if let Some(action) = action {
        app.control_device(action);
    }
}

fn show(
    ui: &mut egui::Ui,
    p: &Palette,
    art: Option<&egui::TextureHandle>,
    view: &View,
) -> Option<DeviceAction> {
    let rect = ui.available_rect_before_wrap();
    let mut action = None;
    let cover = Rect::from_min_size(
        rect.left_top() + vec2(14.0, (rect.height() - BAR_ART_PT) / 2.0),
        vec2(BAR_ART_PT, BAR_ART_PT),
    );
    widgets::paint_art(ui, p, cover, art, widgets::ArtShape::Square);

    let title_x = cover.right() + 12.0;
    let total_w = widgets::text_width(
        ui,
        &widgets::fmt_duration(view.duration as u64),
        &theme::regular(11.0),
    );
    let hide_w = if view.can_hide {
        30.0 + CONTROL_GAP
    } else {
        0.0
    };
    let mute_w = if view.volume.is_some() { 30.0 } else { 0.0 };
    let slider_w = if view.volume.is_some() { VOLUME_W } else { 0.0 };
    let full_cluster_w = 14.0 + slider_w + hide_w;
    let compact = full_field_w(rect.width(), 0.0, total_w, full_cluster_w) < FULL_FIELD_MIN
        || rect.width() - full_cluster_w < rect.width() / 2.0 + TRANSPORT_W / 2.0 + CONTROL_GAP;
    let row_w = 2.0 * (TRANSPORT_ICON_BOX + ui.spacing().item_spacing.x) + PLAY_DIAMETER;
    let slider =
        rect.width() - full_cluster_w - row_w - 2.0 * CONTROL_GAP - title_x >= FULL_FIELD_MIN;
    let cluster_w = if slider {
        full_cluster_w
    } else {
        14.0 + mute_w + hide_w
    };
    let (transport_x, transport_dy) = if compact {
        (rect.right() - cluster_w - CONTROL_GAP - row_w / 2.0, 0.0)
    } else {
        (rect.center().x, TRANSPORT_DY)
    };
    let (bar, field_right) = if compact {
        let bar = Rect::from_min_size(
            rect.left_top() + vec2(14.0, 4.0),
            vec2(rect.width() - 28.0, 4.0),
        );
        (bar, transport_x - row_w / 2.0 - CONTROL_GAP)
    } else {
        let width = seek_width(
            rect.width(),
            rect.right() - cluster_w,
            total_w,
            rect.center().x,
        );
        let bar = Rect::from_center_size(
            egui::pos2(rect.center().x, rect.center().y + SEEK_DY),
            vec2(width, 4.0),
        );
        let label_left = bar.left() - 10.0 - total_w;
        (
            bar,
            (rect.center().x - TRANSPORT_W / 2.0 - CONTROL_GAP).min(label_left - 22.0),
        )
    };
    let field_w = (field_right - title_x).clamp(24.0, FIELD_MAX_W);
    widgets::marquee_line(
        ui,
        egui::pos2(title_x, rect.center().y - 9.0),
        field_w,
        view.title,
        theme::medium(13.0),
        p.text,
        "device-title",
        Sense::hover(),
        false,
    );
    credits(
        ui,
        p,
        egui::pos2(title_x, rect.center().y + 9.0),
        field_w,
        view,
    );

    let mut controls = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_center_size(
                egui::pos2(transport_x, rect.center().y + transport_dy),
                vec2(row_w, PLAY_DIAMETER),
            ))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let mut skip = |ui: &mut egui::Ui, icon, tip, enabled, delta| {
        let button = ui
            .add_enabled_ui(enabled, |ui| widgets::icon_button(ui, p, icon, 16.0, false))
            .inner
            .on_hover_text(tip);
        button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tip));
        if button.clicked() {
            action = Some(DeviceAction::Skip(delta));
        }
    };
    skip(
        &mut controls,
        Icon::SkipBackFilled,
        crate::ui::tips::PREVIOUS,
        view.can_go_back,
        -1,
    );
    let tip = crate::ui::tips::play(!view.paused);
    let play = controls
        .add_enabled_ui(view.controllable, |ui| {
            widgets::play_button(ui, p, !view.paused, PLAY_DIAMETER)
        })
        .inner
        .on_hover_text(tip);
    play.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, view.controllable, tip)
    });
    skip(
        &mut controls,
        Icon::SkipForwardFilled,
        crate::ui::tips::NEXT,
        view.can_skip_next,
        1,
    );
    if play.clicked() {
        action = Some(DeviceAction::Toggle);
    }

    let fraction = if view.duration > 0.0 {
        (view.position / view.duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    if let Some(seconds) =
        widgets::seek_bar(ui, p, bar, fraction, view.duration, view.position, !compact)
        && view.can_seek
    {
        action = Some(DeviceAction::Seek(seconds));
    }

    let mut cluster = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(
                egui::pos2(rect.right() - cluster_w, rect.top()),
                rect.right_bottom(),
            ))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    cluster.spacing_mut().item_spacing.x = CONTROL_GAP;
    cluster.add_space(14.0);
    if let Some(volume) = view.volume {
        if slider {
            if let Some(volume) = widgets::volume_slider(&mut cluster, p, volume, view.unmute_to) {
                action = Some(DeviceAction::Volume(volume));
            }
        } else {
            let muted = volume <= 0.5;
            let icon = if muted { Icon::VolumeX } else { Icon::Volume2 };
            if widgets::icon_button(&mut cluster, p, icon, 16.0, false)
                .on_hover_text(crate::ui::tips::mute(muted))
                .clicked()
            {
                let volume = if muted { view.unmute_to } else { 0.0 };
                action = Some(DeviceAction::Volume(volume));
            }
        }
    }
    if view.can_hide {
        let hide = widgets::icon_button(&mut cluster, p, Icon::MonitorSpeaker, 16.0, true)
            .on_hover_text(crate::ui::tips::HIDE_DEVICE);
        hide.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, crate::ui::tips::HIDE_DEVICE)
        });
        if hide.clicked() {
            action = Some(DeviceAction::Hide);
        }
    }
    action
}

/// The device's name, then the song's artists as far as they fit.
fn credits(ui: &mut egui::Ui, p: &Palette, at: egui::Pos2, width: f32, view: &View) {
    let font = theme::regular(12.0);
    Icon::MonitorSpeaker.image(p.accent, DEVICE_ICON).paint_at(
        ui,
        Rect::from_center_size(
            at + vec2(DEVICE_ICON / 2.0, 0.0),
            vec2(DEVICE_ICON, DEVICE_ICON),
        ),
    );
    let name_x = DEVICE_ICON + 5.0;
    let name = widgets::truncate_to(ui, view.device, theme::medium(12.0), width - name_x);
    crate::emoji::paint_line(
        ui,
        at + vec2(name_x, 0.0),
        &name,
        theme::medium(12.0),
        p.accent,
    );
    let used = name_x + widgets::text_width(ui, &name, &theme::medium(12.0));
    if !view.artists.is_empty() && name == view.device {
        let artists = format!(" • {}", view.artists);
        if width - used >= 40.0 {
            let artists = widgets::truncate_to(ui, &artists, font.clone(), width - used);
            crate::emoji::paint_line(ui, at + vec2(used, 0.0), &artists, font, p.secondary);
        }
    }
    let hit = Rect::from_min_size(at - vec2(0.0, 8.0), vec2(width, 16.0));
    let label = format!("Playing on {}", view.device);
    let response = ui.interact(hit, ui.id().with("device-name"), Sense::hover());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label.as_str()));
    response.on_hover_text(label);
}

#[cfg(all(test, feature = "ui-check"))]
mod ui_check;
