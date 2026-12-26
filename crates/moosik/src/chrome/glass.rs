use crate::theme::{self, Palette};
use egui::{Color32, Rect, Ui, emath::GuiRounding, vec2};

fn glow_colour(fallback: Color32, artwork: Option<[u8; 3]>) -> Color32 {
    let Some([r, g, b]) = artwork else {
        return fallback;
    };
    let peak = r.max(g).max(b);
    let chroma = peak - r.min(g).min(b);
    if chroma < 24 {
        return fallback;
    }
    let scale = |v: u8| (u16::from(v) * 210 / u16::from(peak)) as u8;
    let tint = Color32::from_rgb(scale(r), scale(g), scale(b));
    fallback.lerp_to_gamma(tint, (f32::from(chroma) / 84.0).min(0.86))
}

const GLOW_PEAK: f32 = 0.47;

fn glow_mesh(rect: Rect, light: Backlight, radius: f32) -> egui::Mesh {
    const COLS: u32 = 32;
    const ROWS: u32 = 24;
    let mut mesh = egui::Mesh::default();
    if !rect.is_positive() {
        return mesh;
    }
    let arc = if radius > 0.0 { 8 } else { 0 };
    let rows = ROWS + 2 * arc;
    mesh.reserve_vertices(((COLS + 1) * (rows + 1)) as usize);
    mesh.reserve_triangles((COLS * rows * 2) as usize);
    let colour = light.colour;
    let tint = Color32::from_rgb_additive(colour.r(), colour.g(), colour.b());
    let radius = radius.min(rect.width().min(rect.height()) * 0.5);
    for row in 0..=rows {
        let py = if row < arc {
            rect.top() + radius * row as f32 / arc as f32
        } else if row > arc + ROWS {
            rect.bottom() - radius * (rows - row) as f32 / arc as f32
        } else {
            egui::lerp(
                rect.top() + radius..=rect.bottom() - radius,
                (row - arc) as f32 / ROWS as f32,
            )
        };
        let inset = crate::widgets::corner_inset(radius, (py - rect.top()).min(rect.bottom() - py));
        for col in 0..=COLS {
            let px = egui::lerp(
                rect.left() + inset..=rect.right() - inset,
                col as f32 / COLS as f32,
            );
            let pos = egui::pos2(px, py);
            mesh.colored_vertex(pos, tint.gamma_multiply(light.sample(pos)));
            if row < rows && col < COLS {
                let a = row * (COLS + 1) + col;
                let b = a + COLS + 1;
                mesh.add_triangle(a, b, a + 1);
                mesh.add_triangle(a + 1, b, b + 1);
            }
        }
    }
    mesh
}

pub(crate) fn paint_glow(
    ui: &Ui,
    palette: &Palette,
    fallback: Color32,
    artwork: Option<[u8; 3]>,
    rounded: bool,
) {
    let target = glow_colour(fallback, artwork);
    let ctx = ui.ctx();
    let animate = |i, channel: u8| {
        ctx.animate_value_with_time(egui::Id::new(("shell-glow", i)), channel.into(), 0.55)
            .round() as u8
    };
    let colour = Color32::from_rgb(
        animate(0, target.r()),
        animate(1, target.g()),
        animate(2, target.b()),
    );
    let opacity = palette.glow_strength(colour, GLOW_PEAK);
    let light = Backlight {
        colour,
        strength: opacity,
        screen: ctx.content_rect(),
    };
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("shell-backlight"), light));
    let radius = if rounded {
        f32::from(theme::WINDOW_RADIUS)
    } else {
        0.0
    };
    ui.painter().add(glow_mesh(light.screen, light, radius));
}

#[derive(Clone, Copy)]
struct Backlight {
    colour: Color32,
    strength: f32,
    screen: Rect,
}

fn field(x: f32, y: f32) -> f32 {
    let spot = |cx, cy, w, h| {
        let dx: f32 = (x - cx) / w;
        let dy: f32 = (y - cy) / h;
        (1.0 - dx * dx - dy * dy).max(0.0).powi(3)
    };
    GLOW_PEAK * spot(0.77, 0.28, 0.59, 0.41)
        + 0.38 * spot(0.13, 0.68, 0.5, 0.5)
        + 0.24 * spot(0.68, 1.04, 0.83, 0.39)
}

impl Backlight {
    fn sample(self, pos: egui::Pos2) -> f32 {
        let uv = (pos - self.screen.min) / self.screen.size();
        field(uv.x, uv.y) * self.strength
    }
}

fn rim_mesh(
    rect: Rect,
    radius: f32,
    light: Backlight,
    pointer: Option<egui::Pos2>,
    strength: f32,
    pixels_per_point: f32,
) -> egui::Mesh {
    const LAYERS: u32 = 6;
    let delta = rect.size() - egui::Vec2::splat(radius * 2.0);
    let (corners, r) = if delta.abs().max_elem() < egui::emath::GUI_ROUNDING {
        (
            Rect::from_center_size(rect.center(), egui::Vec2::ZERO),
            radius,
        )
    } else {
        let rect = rect.round_to_pixels(pixels_per_point);
        let r = radius.min(rect.height().min(rect.width()) * 0.5);
        (rect.shrink(r), r)
    };
    let steps = (3.0 * (r * pixels_per_point).sqrt())
        .ceil()
        .clamp(6.0, 32.0) as u32;
    let segments = |length: f32| (length / 26.0).ceil().max(1.0) as u32;
    let horizontal = segments(corners.width());
    let vertical = segments(corners.height());
    let count = 4 * steps + 2 * (horizontal + vertical);
    let mut mesh = egui::Mesh::default();
    mesh.reserve_vertices((count * LAYERS) as usize);
    mesh.reserve_triangles((count * (LAYERS - 1) * 2) as usize);
    let depth = (r * 0.52).min(8.0);
    let pixel = pixels_per_point.recip();
    let shoulder = 0.85_f32.min(depth * 0.28);
    let feather = (0.5 * pixel).min(shoulder);
    let shadow = (shoulder + pixel.max(0.65)).min(depth * 0.55);
    let key = vec2(-0.61, -0.79);
    let centres = [
        corners.left_top(),
        corners.right_top(),
        corners.right_bottom(),
        corners.left_bottom(),
    ];
    for (corner, centre) in centres.iter().copied().enumerate() {
        let side = if corner % 2 == 0 {
            horizontal
        } else {
            vertical
        };
        let span = centres[(corner + 1) % 4] - centre;
        for step in 0..steps + side {
            let angle = (corner as f32 + step.min(steps) as f32 / steps as f32 - 2.0)
                * std::f32::consts::FRAC_PI_2;
            let normal = egui::Vec2::angled(angle);
            let edge =
                centre + normal * r + span * (step.saturating_sub(steps) as f32 / side as f32);
            let specular = normal.dot(key).abs().powi(5);
            let proximity =
                pointer.map_or(0.0, |p| (1.0 - p.distance(edge) / 105.0).max(0.0).powi(2));
            let reflection = (0.07 + 0.41 * specular + proximity * 0.38) * strength;
            let through = light.sample(edge - normal * (depth * 5.0));
            let bend = (through - light.sample(edge)) * strength;
            let caustic =
                Color32::from_rgb_additive(light.colour.r(), light.colour.g(), light.colour.b())
                    .gamma_multiply(bend.max(0.0));
            let shade = (0.06 + (-bend).max(0.0)) * strength;
            let white = |v: f32| Color32::from_white_alpha((255.0 * v) as u8);
            for (inset, colour) in [
                (-feather, Color32::TRANSPARENT),
                (feather, white(reflection)),
                (shoulder, white(reflection * 0.78)),
                (shadow, Color32::from_black_alpha((255.0 * shade) as u8)),
                (
                    depth * 0.59,
                    caustic.lerp_to_gamma(white(reflection * 0.32), 0.55),
                ),
                (depth, Color32::TRANSPARENT),
            ] {
                mesh.colored_vertex(edge - normal * inset, colour);
            }
            let a = mesh.vertices.len() as u32 - LAYERS;
            let b = (a + LAYERS) % (count * LAYERS);
            for j in 0..LAYERS - 1 {
                mesh.add_triangle(a + j, b + j, a + j + 1);
                mesh.add_triangle(a + j + 1, b + j, b + j + 1);
            }
        }
    }
    mesh
}

pub(crate) fn menu<R>(ui: &mut Ui, p: &Palette, contents: impl FnOnce(&mut Ui) -> R) -> R {
    if p.glow.is_none() || ui.is_sizing_pass() {
        return contents(ui);
    }
    let Some(mut light) = ui
        .ctx()
        .data(|d| d.get_temp::<Backlight>(egui::Id::new("shell-backlight")))
    else {
        return contents(ui);
    };
    let tint = ui.painter().add(egui::Shape::Noop);
    let result = contents(ui);
    let frame = ui.stack().info.frame;
    let rect = frame
        .widget_rect(ui.min_rect())
        .round_to_pixels(ui.ctx().pixels_per_point());
    let radius = f32::from(frame.corner_radius.nw);
    light.strength *= 0.34;
    ui.painter().set(tint, glow_mesh(rect, light, radius));
    paint_rim(ui.painter(), rect, radius, 1.0);
    result
}

pub(crate) fn rim(painter: &egui::Painter, p: &Palette, rect: Rect, radius: f32, strength: f32) {
    if p.glow.is_some() {
        paint_rim(painter, rect, radius, strength);
    }
}

pub(crate) fn panel_rim(painter: &egui::Painter, rect: Rect) {
    paint_rim(painter, rect, f32::from(theme::PANEL_RADIUS), 0.85);
}

fn paint_rim(painter: &egui::Painter, rect: Rect, radius: f32, strength: f32) {
    if rect.width().min(rect.height()) < 12.0 || !painter.clip_rect().intersects(rect) {
        return;
    }
    let ctx = painter.ctx();
    if let Some(light) =
        ctx.data(|data| data.get_temp::<Backlight>(egui::Id::new("shell-backlight")))
    {
        painter.add(rim_mesh(
            rect,
            radius,
            light,
            ctx.pointer_hover_pos(),
            strength,
            ctx.pixels_per_point(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "ui-check")]
    use crate::chrome::paint_background;

    #[test]
    fn reflection_follows_the_pointer_and_stays_inside_the_rim() {
        let rect = Rect::from_min_size(egui::pos2(24.0, 16.0), vec2(656.0, 32.0));
        let light = Backlight {
            colour: Color32::from_rgb(210, 54, 37),
            strength: 1.0,
            screen: Rect::from_min_size(egui::Pos2::ZERO, vec2(730.0, 575.0)),
        };
        let still = rim_mesh(rect, 16.0, light, None, 1.0, 1.0);
        let hover = rim_mesh(rect, 16.0, light, Some(rect.center_top()), 1.0, 1.0);
        assert!(still.is_valid() && hover.is_valid());
        assert!(
            still
                .vertices
                .iter()
                .all(|v| v.color == Color32::TRANSPARENT || rect.contains(v.pos))
        );
        let mid = still
            .vertices
            .iter()
            .position(|v| v.pos.distance(rect.center_top() + vec2(0.0, 0.5)) < 0.01)
            .unwrap();
        assert!(hover.vertices[mid].color.a() > still.vertices[mid].color.a());
        assert_eq!(hover.vertices[1].color, still.vertices[1].color);
    }

    #[test]
    fn glass_edges_blend_over_one_physical_pixel() {
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(248.0, 72.0));
        let light = Backlight {
            colour: Color32::WHITE,
            strength: 0.0,
            screen: rect,
        };
        for radius in [4.0, 11.0, 20.0] {
            let mut count = 0;
            for scale in [1.0, 1.25, 2.0] {
                let mesh = rim_mesh(rect, radius, light, None, 1.0, scale);
                assert!(mesh.is_valid());
                assert!(mesh.vertices.len() >= count);
                count = mesh.vertices.len();
                let (strips, remainder) = mesh.vertices.as_chunks::<6>();
                assert!(remainder.is_empty());
                for strip in strips {
                    let outside = strip[0];
                    assert_eq!(outside.color, Color32::TRANSPARENT);
                    assert!(strip[1].color.a() > 0);
                    assert!((outside.pos.distance(strip[1].pos) * scale - 1.0).abs() < 0.001);
                    assert!(
                        strip
                            .iter()
                            .map(|v| v.pos.distance(outside.pos))
                            .is_sorted()
                    );
                    assert_eq!(strip[5].color, Color32::TRANSPARENT);
                }
            }
        }
    }

    #[test]
    fn animated_circular_rim_follows_the_fill_between_pixels() {
        let centre = egui::pos2(640.0, 766.0);
        let light = Backlight {
            colour: Color32::WHITE,
            strength: 0.0,
            screen: Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0)),
        };
        for radius in [18.8, 20.0, 20.8] {
            let rect = Rect::from_center_size(centre, egui::Vec2::splat(2.0 * radius));
            for scale in [1.0, 1.25, 2.0] {
                let mesh = rim_mesh(rect, radius, light, None, 1.0, scale);
                for strip in mesh.vertices.as_chunks::<6>().0 {
                    let edge = strip[0].pos.lerp(strip[1].pos, 0.5);
                    assert!((edge.distance(centre) - radius).abs() < 0.001);
                }
            }
        }
    }

    #[test]
    fn neutral_art_keeps_the_theme_colour() {
        let fallback = Color32::from_rgb(210, 54, 37);
        assert_eq!(glow_colour(fallback, None), fallback);
        for v in [0, 128, 255] {
            assert_eq!(glow_colour(fallback, Some([v; 3])), fallback);
        }
        let blue = glow_colour(fallback, Some([12, 39, 194]));
        assert!(blue.b() > blue.r());
    }

    #[cfg(feature = "ui-check")]
    #[test]
    #[ignore = "renders navigation at multiple display scales to MOOSIK_UI_CHECK_DIR"]
    fn render_navigation() {
        use crate::{icons::Icon, widgets};
        let dir = std::path::PathBuf::from(std::env::var_os("MOOSIK_UI_CHECK_DIR").unwrap());
        let palette = theme::custom::parse("Afterglow", include_str!("../../themes/Afterglow.css"))
            .unwrap()
            .palette()
            .with_card_outline(true);
        for scale in [1.0, 1.25, 2.0] {
            let mut installed = false;
            let mut harness = egui_kittest::Harness::builder()
                .with_size([360.0, 172.0])
                .with_pixels_per_point(scale)
                .build_ui(|ui| {
                    if !installed {
                        theme::install(ui.ctx());
                        theme::apply(ui.ctx(), &palette);
                        installed = true;
                        return;
                    }
                    paint_background(ui, &palette, false);
                    paint_glow(ui, &palette, palette.glow.unwrap(), None, false);
                    ui.spacing_mut().item_spacing.x = theme::GUTTER;
                    ui.horizontal_top(|ui| {
                        for compact in [false, true] {
                            let width = if compact {
                                theme::SIDEBAR_RAIL - theme::GUTTER
                            } else {
                                272.0
                            };
                            egui::Frame::NONE
                                .fill(palette.shell_fill())
                                .corner_radius(theme::PANEL_RADIUS)
                                .inner_margin(theme::CARD_INSET_X as i8)
                                .show(ui, |ui| {
                                    ui.set_width(width - 2.0 * theme::CARD_INSET_X);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 4.0;
                                        for (icon, name) in [
                                            (Icon::House, "Home"),
                                            (Icon::Compass, "Explore"),
                                            (Icon::Library, "Library"),
                                        ] {
                                            widgets::nav_item(
                                                ui,
                                                &palette,
                                                icon,
                                                name,
                                                name == "Library",
                                                compact,
                                            );
                                        }
                                    });
                                    let card = ui.min_rect().expand(theme::CARD_INSET_X);
                                    assert_eq!(card.size(), vec2(width, 156.0));
                                    let _edge = widgets::CardEdge::new(ui, card, &palette);
                                });
                        }
                    });
                });
            harness.hover_at(egui::pos2(140.0, 32.0));
            for _ in 0..8 {
                harness.step();
            }
            harness
                .render()
                .unwrap()
                .save(dir.join(format!("nav-{}.png", scale * 100.0)))
                .unwrap();
        }
    }

    #[cfg(feature = "ui-check")]
    #[test]
    #[ignore = "renders Afterglow to MOOSIK_UI_CHECK_DIR"]
    fn render_afterglow() {
        use crate::widgets;
        use egui_kittest::kittest::Queryable;

        let mut options = theme::custom::BUILTIN
            .iter()
            .filter_map(|&(name, css)| {
                let theme = theme::custom::parse(name, css).unwrap();
                theme.dark.then_some((theme.palette().accent, name))
            })
            .collect::<Vec<_>>();
        options.sort_by_key(|(_, name)| *name);
        let dir = std::path::PathBuf::from(std::env::var_os("MOOSIK_UI_CHECK_DIR").unwrap());
        let palette = theme::custom::parse("Afterglow", include_str!("../../themes/Afterglow.css"))
            .unwrap()
            .palette();
        for (label, size, art, rounded) in [
            ("wide", [920.0, 412.0], None, false),
            ("narrow", [496.0, 496.0], Some([10, 80, 150]), false),
            ("yellow", [920.0, 412.0], Some([255, 255, 0]), true),
            ("theme-wide", [920.0, 672.0], None, false),
            ("theme-narrow", [496.0, 766.0], Some([10, 80, 150]), false),
        ] {
            let mut installed = false;
            let expanded = label.starts_with("theme-");
            let mut harness = egui_kittest::Harness::builder()
                .with_size(size)
                .build_ui(|ui| {
                    if !installed {
                        theme::install(ui.ctx());
                        theme::apply(ui.ctx(), &palette);
                        installed = true;
                        return;
                    }
                    paint_background(ui, &palette, rounded);
                    paint_glow(ui, &palette, palette.glow.unwrap(), art, rounded);
                    let panel = egui::Frame::NONE
                        .fill(palette.shell_fill())
                        .inner_margin(theme::PAGE_INSET_X as i8)
                        .corner_radius(theme::PANEL_RADIUS)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            if expanded {
                                ui.set_min_height(size[1] - 140.0);
                            }
                            crate::ui::page_title(ui, &palette, "Settings");
                            ui.horizontal(|ui| {
                                for name in ["Appearance", "Playback", "Providers", "Shortcuts"] {
                                    widgets::chip(ui, &palette, name, name == "Appearance");
                                }
                            });
                            ui.add_space(20.0);
                            widgets::setting_group(ui, &palette, Some("Colours"), |ui, group| {
                                group.row(ui, "Theme", "Hover to preview. Click to keep.", |ui| {
                                    widgets::dropdown(
                                        ui,
                                        &palette,
                                        ui.id().with("scheme-dropdown"),
                                        palette.accent,
                                        "Afterglow",
                                        &options,
                                    );
                                });
                                if expanded {
                                    group.row(
                                        ui,
                                        "Your own themes",
                                        "Drop a theme file in the folder and it appears above.",
                                        |ui| {
                                            widgets::outline_button(ui, &palette, "Open folder");
                                        },
                                    );
                                }
                                group.row(ui, "Adaptive header colour", "", |ui| {
                                    widgets::toggle(
                                        ui,
                                        &palette,
                                        ui.id().with("adaptive"),
                                        &mut true,
                                    );
                                });
                            });
                        });
                    rim(
                        ui.painter(),
                        &palette,
                        panel.response.rect,
                        theme::PANEL_RADIUS as f32,
                        0.85,
                    );
                    ui.add_space(8.0);
                    let player = egui::Frame::NONE
                        .fill(palette.shell_fill())
                        .inner_margin(10)
                        .corner_radius(theme::PANEL_RADIUS)
                        .show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                widgets::play_button(ui, &palette, true, 40.0);
                            });
                        });
                    rim(
                        ui.painter(),
                        &palette,
                        player.response.rect,
                        f32::from(theme::PANEL_RADIUS),
                        1.0,
                    );
                });
            harness.step();
            if expanded {
                harness.get_by_label("Afterglow").click();
                for _ in 0..4 {
                    harness.step();
                }
                let pos = harness
                    .get_all_by_label("Afterglow")
                    .last()
                    .unwrap()
                    .rect()
                    .center()
                    + vec2(45.0, 0.0);
                harness.hover_at(pos);
                for _ in 0..10 {
                    harness.step();
                }
            }
            let image = harness.render().unwrap();
            image
                .save(dir.join(format!("afterglow-{label}.png")))
                .unwrap();
        }
    }

    #[test]
    fn glow_keeps_window_alpha_and_stays_inside_the_frame() {
        let colour = Color32::from_rgb(210, 54, 37);
        let rect = Rect::from_min_size(egui::pos2(12.0, 8.0), vec2(730.0, 575.0));
        for rounded in [false, true] {
            let radius = if rounded {
                f32::from(theme::WINDOW_RADIUS)
            } else {
                0.0
            };
            let mesh = glow_mesh(
                rect,
                Backlight {
                    colour,
                    strength: 0.5,
                    screen: rect,
                },
                radius,
            );
            assert!(mesh.is_valid());
            if rounded {
                let edge = rect.top() + f32::from(theme::WINDOW_RADIUS);
                assert!(
                    mesh.vertices
                        .iter()
                        .any(|v| v.pos == egui::pos2(rect.left(), edge))
                );
            }
            assert!(mesh.vertices.iter().any(|v| v.color.r() > 40));
            assert!(
                mesh.vertices
                    .iter()
                    .all(|v| { rect.contains(v.pos) && v.color.a() == 0 && v.color.r() <= 50 })
            );
        }
    }
}
