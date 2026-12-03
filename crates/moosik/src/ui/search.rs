//! The search results page: two tiers, matching [`SearchScope`]'s own doc comment.
//!
//! `All` renders the one ranked cross-type response as a single list — the unfiltered response
//! ranks every type against every other, and splitting it up throws that away, which is how
//! `travis` used to surface the Scottish band ahead of Travis Scott. Every other scope instead
//! renders `app.scoped_results`, a dedicated per-category request: the mixed response often
//! carries far fewer of a given kind than actually exist (confirmed live — twelve real artist
//! matches for "the weeknd" against one in the mixed response), so narrowing to a scope re-asks
//! YouTube for that category specifically rather than filtering the same short list down further.
//!
//! There is no separate "top result" card in the `All` view. Every row is the same height, and
//! the top result is simply the first one — see [`crate::innertube::parse_search`] for why
//! YouTube's own card is folded into the ranking rather than shown separately.

use crate::app::App;
use crate::model::{Provider, SearchScope};
use crate::ui::centered;
use crate::widgets;

pub fn page(app: &mut App, ui: &mut egui::Ui) {
    let available = app.available_providers();
    if app.searching_video_link {
        crate::ui::page_title(ui, &app.palette, "YouTube video");
        if app.searching {
            widgets::skeleton_rows(ui, &app.palette, 1);
        } else {
            crate::ui::page_scroll(app, "search").show(ui, |ui| results_list(app, ui, true));
        }
        return;
    }
    let heading = if app.searching {
        format!("Searching “{}”…", app.searched)
    } else if app.searched.is_empty() {
        "Search".to_owned()
    } else {
        format!("Results for “{}”", app.searched)
    };
    crate::ui::page_title(ui, &app.palette, &heading);

    let mut picked = None;
    if available.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            if widgets::chip(ui, &app.palette, "All", app.search_provider.is_none()).clicked() {
                picked = Some(None);
            }
            for &provider in &available {
                if widgets::chip(
                    ui,
                    &app.palette,
                    provider.name(),
                    app.search_provider == Some(provider),
                )
                .clicked()
                {
                    picked = Some(Some(provider));
                }
            }
        });
        ui.add_space(8.0);
    }
    if let Some(provider) = picked {
        app.select_search_provider(provider);
        return;
    }

    scope_chips(app, ui, !app.searched.is_empty());
    search_warnings(app, ui);

    if let Some(status) = app
        .status
        .clone()
        .filter(|_| app.search_scope == SearchScope::All)
    {
        if app.search_failed {
            // The raw chain is in the log; the page says it plainly, and no connection reads
            // as the offline page.
            let message = if app.search_provider != Some(Provider::YouTubeMusic)
                || crate::api::looks_offline(&status)
            {
                status
            } else {
                "Couldn't search right now.".to_owned()
            };
            crate::ui::failed(app, ui, message, |app| {
                let query = app.searched.clone();
                app.search_again(query);
            });
        } else {
            no_results(app, ui, &status);
        }
        return;
    }
    if app.searched.is_empty() || (app.results.is_empty() && app.search_scope == SearchScope::All) {
        if app.searching {
            // The chips are always these, so they show from the start and the rows below land
            // where the results will; a click waits for the results.
            widgets::skeleton_rows(ui, &app.palette, 12);
        } else {
            centered(
                app,
                ui,
                if !app.searched.is_empty() && !app.search_warnings.is_empty() {
                    "No matches from the sources that replied."
                } else if app.search_provider == Some(Provider::Local) {
                    "Search music from the folders added in Settings."
                } else if app.search_provider == Some(Provider::Spotify) {
                    "Type in the search box above."
                } else if app.search_provider.is_none() {
                    "Search your music above."
                } else {
                    "Type in the search box above. No sign-in needed."
                },
            );
        }
        return;
    }

    if app.search_scope == SearchScope::All {
        did_you_mean(app, ui);
    }

    if app.search_scope == SearchScope::All {
        if !app
            .results
            .items
            .iter()
            .any(|e| app.search_scope.matches(e))
        {
            centered(app, ui, "Nothing of that kind in these results.");
            return;
        }
    } else if app.scoped_loading {
        widgets::skeleton_rows(ui, &app.palette, 12);
        return;
    } else if let Some(error) = app.scoped_error.clone() {
        // The raw chain (a JSON path into YouTube's reply) is for the log, not the page; the
        // offline check still gets it, so no connection reads as the offline page.
        let message = if crate::api::looks_offline(&error) {
            error
        } else {
            format!(
                "Couldn't load {} for this search.",
                app.search_scope.label().to_lowercase()
            )
        };
        crate::ui::failed(app, ui, message, App::retry_scoped_search);
        return;
    } else if app.scoped_results.is_empty() {
        centered(app, ui, "Nothing of that kind found.");
        return;
    }

    crate::ui::page_scroll(app, "search").show(ui, |ui| {
        results_list(app, ui, app.search_scope == SearchScope::All);
    });
}

fn search_warnings(app: &mut App, ui: &mut egui::Ui) {
    let warnings = if app.search_scope == SearchScope::All {
        &app.search_warnings
    } else {
        &app.scoped_warnings
    };
    if warnings.is_empty() {
        return;
    }
    for warning in warnings {
        ui.label(
            egui::RichText::new(warning)
                .font(crate::theme::regular(12.0))
                .color(app.palette.danger),
        );
    }
    if widgets::outline_button(ui, &app.palette, "Try again").clicked() {
        if app.search_scope == SearchScope::All {
            app.search_again(app.searched.clone());
        } else {
            app.retry_scoped_search();
        }
    }
    ui.add_space(8.0);
}

/// YouTube's empty answer, in its own words, with its "Did you mean" spelling under it.
fn no_results(app: &mut App, ui: &mut egui::Ui, message: &str) {
    ui.add_space((ui.available_height() * 0.3).max(24.0));
    ui.vertical_centered(|ui| {
        ui.set_max_width(ui.available_width().min(460.0));
        ui.label(
            egui::RichText::new(message)
                .font(crate::theme::regular(13.0))
                .color(app.palette.dim),
        );
        if app.results.did_you_mean.is_some() {
            ui.add_space(8.0);
            // A horizontal row does not centre itself, so it is placed by last frame's width.
            let id = ui.id().with("did-you-mean-width");
            let width: f32 = ui.ctx().data(|d| d.get_temp(id)).unwrap_or(0.0);
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                let start = ui.cursor().min.x;
                let end = did_you_mean_line(app, ui);
                ui.ctx().data_mut(|d| d.insert_temp(id, end - start));
            });
        }
    });
}

/// "Did you mean: …" above results YouTube matched loosely.
fn did_you_mean(app: &mut App, ui: &mut egui::Ui) {
    if app.results.did_you_mean.is_none() {
        return;
    }
    ui.horizontal(|ui| {
        did_you_mean_line(app, ui);
    });
    ui.add_space(6.0);
}

/// The line itself, its suggestion a link that searches it. Returns where the line ends.
fn did_you_mean_line(app: &mut App, ui: &mut egui::Ui) -> f32 {
    let Some(suggestion) = app.results.did_you_mean.clone() else {
        return ui.cursor().min.x;
    };
    let p = app.palette;
    ui.spacing_mut().item_spacing.x = 4.0;
    ui.label(
        egui::RichText::new("Did you mean:")
            .font(crate::theme::regular(13.0))
            .color(p.secondary),
    );
    let link = ui.add(
        egui::Label::new(
            egui::RichText::new(&suggestion)
                .font(crate::theme::bold(13.0))
                .color(p.text),
        )
        .sense(egui::Sense::click()),
    );
    if link.hovered() {
        ui.painter().hline(
            link.rect.x_range(),
            link.rect.bottom() - 1.0,
            egui::Stroke::new(1.0, p.text),
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if link.clicked() {
        app.search_again(suggestion);
    }
    link.rect.right()
}

/// Picks which tier of the page renders: `All` narrows the same ranked list down to one kind
/// (never a second request); every other scope triggers (or reuses) a dedicated per-category
/// fetch — see [`SearchScope`]'s own doc comment for why. Chips rather than a dropdown, matching
/// the rail's own filter row (`library.rs`) — a handful of mutually-exclusive choices read
/// fastest as a row you can see all of at once.
/// The scope chips. `live` is false while the first results are still coming: the chips show,
/// but a scope cannot be picked until there is a search to scope.
fn scope_chips(app: &mut App, ui: &mut egui::Ui, live: bool) {
    let available = app.available_providers();
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        for &scope in app
            .search_provider
            .map_or(SearchScope::ALL.as_slice(), Provider::search_scopes)
        {
            if !available
                .iter()
                .any(|provider| provider.search_scopes().contains(&scope))
            {
                continue;
            }
            if widgets::chip(ui, &app.palette, scope.label(), app.search_scope == scope).clicked() {
                picked = Some(scope);
            }
        }
    });
    if let Some(scope) = picked.filter(|_| live) {
        app.search_scope = scope;
        app.fetch_scoped_search(scope);
    }
    ui.add_space(4.0);
}

fn results_list(app: &mut App, ui: &mut egui::Ui, all: bool) {
    let revision = if all {
        app.results_generation.wrapping_mul(2)
    } else {
        app.scoped_results_generation
            .wrapping_mul(2)
            .wrapping_add(1)
    };
    let enabled = app.search_provider.is_none() && app.can_group_sources();
    let mut state = std::mem::take(&mut app.search_source_rows);
    let entries = if all {
        &app.results.items
    } else {
        &app.scoped_results
    };
    state.set_entries(entries, revision, enabled);
    crate::ui::source_rows::draw(
        app,
        ui,
        &mut state,
        "search-sources",
        crate::ui::source_rows::Playback::Single,
    );
    app.search_source_rows = state;
}
