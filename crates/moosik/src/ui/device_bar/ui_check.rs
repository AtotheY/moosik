//! Offscreen interaction check for another device's player bar.
use super::{View, show};
use crate::{app::DeviceAction, theme};
use egui_kittest::{Harness, kittest::Queryable};

fn view() -> View<'static> {
    View {
        device: "Pixel 9",
        title: "Northbound",
        artists: "Studio Ensemble, Night Train".to_owned(),
        paused: false,
        position: 61.0,
        duration: 210.0,
        volume: Some(60.0),
        unmute_to: 60.0,
        controllable: true,
        can_skip_next: true,
        can_go_back: true,
        can_seek: true,
        can_hide: true,
    }
}

#[test]
#[ignore = "run scripts/ui-check device to capture rendered artifacts"]
fn device() {
    let dir = std::path::PathBuf::from(
        std::env::var_os("MOOSIK_UI_CHECK_DIR").expect("output directory"),
    );
    let palette = theme::Palette::dark();
    let states = [
        ("playing", view()),
        (
            "long",
            View {
                device: "Living room speakers and television",
                title: "A very long song title that cannot fit beside the controls at any width",
                paused: true,
                ..view()
            },
        ),
        (
            "locked",
            View {
                volume: None,
                controllable: false,
                can_skip_next: false,
                can_go_back: false,
                can_seek: false,
                can_hide: false,
                ..view()
            },
        ),
    ];
    for (size, width) in [("normal", 1100.0), ("narrow", 540.0)] {
        for (name, view) in &states {
            let mut initialized = false;
            let mut h = Harness::builder()
                .with_size([width, theme::PLAYER_BAR_HEIGHT + 16.0])
                .build_ui_state(
                    |ui, actions: &mut Vec<DeviceAction>| {
                        if !initialized {
                            theme::install(ui.ctx());
                            theme::apply(ui.ctx(), &palette);
                            initialized = true;
                            return; // Named fonts take effect on the next frame.
                        }
                        ui.painter()
                            .rect_filled(ui.ctx().content_rect(), 0.0, palette.window);
                        ui.scope(|ui| {
                            actions.extend(show(ui, &palette, None, view));
                        });
                    },
                    Vec::new(),
                );
            h.step();
            h.run();
            h.render()
                .expect("render offscreen device bar")
                .save(dir.join(format!("{size}-{name}.png")))
                .expect("write screenshot");
            h.get_by_label(&format!("Playing on {}", view.device));
            if view.controllable {
                let play = crate::ui::tips::play(!view.paused);
                for (label, action) in [
                    (play, DeviceAction::Toggle),
                    (crate::ui::tips::NEXT, DeviceAction::Skip(1)),
                    (crate::ui::tips::PREVIOUS, DeviceAction::Skip(-1)),
                    (crate::ui::tips::HIDE_DEVICE, DeviceAction::Hide),
                ] {
                    h.state_mut().clear();
                    h.get_by_label(label).click();
                    h.run();
                    assert_eq!(h.state().as_slice(), [action], "{size} {name} {label}");
                }
            } else {
                h.get_by_label(crate::ui::tips::NEXT).click();
                h.run();
                assert!(h.state().is_empty(), "a locked device took a control");
                assert!(
                    h.query_by_label(crate::ui::tips::HIDE_DEVICE).is_none(),
                    "offered a way back to an empty player"
                );
            }
        }
    }
}
